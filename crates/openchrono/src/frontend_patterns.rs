//! Pattern sections of `openchrono frontend-scan`: how many ways the source does the same
//! thing, and what the tests hold on to.
//!
//! Each row and each counter stands for one text pattern. A counter reads a file once from
//! start to end. Which hooks, files and names are listed is decided in `verified_frontend`.

use crate::frontend_scan::Tree;
use crate::frontend_text::{
    Doc, Pat, Row, call_follows, code_list, count_in, count_row, line, line_count, most_common,
    next_word_after_space, prepare, skip_spaces, table, word_at,
};
use crate::verified_frontend::{
    is_hex_byte, is_space_byte, is_state_heavy, is_word_byte, occurs_repeatedly,
};
use std::collections::{BTreeMap, BTreeSet};

/// Hook name and the first file that exports it.
type Homes<'a> = BTreeMap<&'a str, &'a str>;

/// Hook name and the other files that call it.
type Callers<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;

/// How many query keys without a user or account word the summary line names.
const BARE_KEYS_SHOWN: usize = 12;

/// How many files that send POST without a request id the summary line names.
const UNMARKED_WRITERS_SHOWN: usize = 8;

/// How many files the table of repeated names shows for one name.
const NAME_FILES_SHOWN: usize = 3;

/// Words that tie a query key to one user or account.
const KEY_OWNERS: [&str; 6] = ["user", "account", "viewer", "subject", "owner", "session"];

/// Lower-case spellings of a request id or an idempotency key.
const REQUEST_ID_WORDS: [&str; 11] = [
    "idempot",
    "requestid",
    "request_id",
    "clientmessageid",
    "client_messageid",
    "clientmessage_id",
    "client_message_id",
    "clientturnid",
    "client_turnid",
    "clientturn_id",
    "client_turn_id",
];

/// Endings of a hook name that say "read", "load" or "send" without saying what.
const GENERAL_HOOK_ENDINGS: [&str; 20] = [
    "Query", "Queries", "Fetch", "Read", "Load", "Loader", "Poll", "Polling", "Polled", "Request",
    "Resource", "Async", "Data", "Mutation", "Command", "Action", "Api", "Client", "Retry", "Live",
];

const RETRY_BETWEEN_TAGS: [&str; 5] = ["try again", "retry", "reload", "重试", "再试"];

const RETRY_QUOTED: [&str; 3] = ["try again", "retry", "重试"];

const SIGN_OUT_STARTS: [&str; 4] = ["logout", "log_out", "signout", "sign_out"];

const SELECTOR_CALLS: [&str; 5] = [
    "locator",
    "querySelector",
    "querySelectorAll",
    "$",
    "closest",
];

/// Lower-case parts of an import source that name an own test harness or a fake framework.
const HARNESS_WORDS: [&str; 8] = [
    "harness",
    "fakereact",
    "fake-react",
    "mockreact",
    "mock-react",
    "testrenderer",
    "test-renderer",
    "shim",
];

const SERVER_DATA: &[Row] = &[
    Row {
        label: "useQuery",
        any: &[Pat::Call("useQuery")],
    },
    Row {
        label: "useInfiniteQuery",
        any: &[Pat::Call("useInfiniteQuery")],
    },
    Row {
        label: "useSuspenseQuery",
        any: &[Pat::CallBetween("useSuspense", "Query")],
    },
    Row {
        label: "useMutation",
        any: &[Pat::Call("useMutation")],
    },
    Row {
        label: "useSWR",
        any: &[Pat::CallStarting("useSWR")],
    },
    Row {
        label: "fetch()",
        any: &[Pat::Custom(count_plain_fetch)],
    },
    Row {
        label: "axios",
        any: &[Pat::WordThen("axios", "."), Pat::WordThen("axios", "(")],
    },
    Row {
        label: "EventSource / WebSocket",
        any: &[Pat::Text("new EventSource("), Pat::Text("new WebSocket(")],
    },
    Row {
        label: "setInterval",
        any: &[Pat::WordThen("setInterval", "(")],
    },
    Row {
        label: "own retry or backoff",
        any: &[
            Pat::TextNoCase("backoff"),
            Pat::TextNoCase("retrydelay"),
            Pat::TextNoCase("retryafter"),
            Pat::TextNoCase("retry-after"),
        ],
    },
    Row {
        label: "idempotency key",
        any: &[Pat::TextNoCase("idempotency")],
    },
    Row {
        label: "query cache writes",
        any: &[
            Pat::Member("setQueryData"),
            Pat::Member("invalidateQueries"),
            Pat::Member("setQueriesData"),
        ],
    },
];

const STATE: &[Row] = &[
    Row {
        label: "useState",
        any: &[Pat::Call("useState")],
    },
    Row {
        label: "useReducer",
        any: &[Pat::Call("useReducer")],
    },
    Row {
        label: "useRef",
        any: &[Pat::Call("useRef")],
    },
    Row {
        label: "useEffect / useLayoutEffect",
        any: &[
            Pat::WordThen("useEffect", "("),
            Pat::WordThen("useLayoutEffect", "("),
            Pat::WordThen("useInsertionEffect", "("),
        ],
    },
    Row {
        label: "createContext",
        any: &[Pat::Call("createContext")],
    },
    Row {
        label: "store libraries",
        any: &[
            Pat::Call("createStore"),
            Pat::Call("createSlice"),
            Pat::Call("configureStore"),
            Pat::Call("defineStore"),
            Pat::Call("atom"),
            Pat::Call("createMachine"),
            Pat::Call("makeAutoObservable"),
            Pat::Call("proxy"),
            Pat::Custom(count_store_create),
        ],
    },
    Row {
        label: "useSyncExternalStore",
        any: &[Pat::WordThen("useSyncExternalStore", "(")],
    },
    Row {
        label: "localStorage",
        any: &[Pat::Word("localStorage")],
    },
    Row {
        label: "sessionStorage",
        any: &[Pat::Word("sessionStorage")],
    },
    Row {
        label: "AsyncStorage / SecureStore",
        any: &[
            Pat::Word("AsyncStorage"),
            Pat::Word("SecureStore"),
            Pat::Word("MMKV"),
        ],
    },
    Row {
        label: "custom window events",
        any: &[Pat::Text("new CustomEvent("), Pat::Text("dispatchEvent(")],
    },
    Row {
        label: "direct history or location writes",
        any: &[
            Pat::Text("history.pushState("),
            Pat::Text("history.replaceState("),
            Pat::Custom(count_location_writes),
        ],
    },
];

const FEEDBACK: &[Row] = &[
    Row {
        label: "<button> written directly",
        any: &[Pat::Tag("button")],
    },
    Row {
        label: "role=\"alert\" by hand",
        any: &[Pat::Text("role=\"alert\"")],
    },
    Row {
        label: "role=\"dialog\" or <dialog>",
        any: &[
            Pat::Text("role=\"dialog\""),
            Pat::Text("role=\"alertdialog\""),
            Pat::Tag("dialog"),
        ],
    },
    Row {
        label: "Modal / Dialog / Sheet components",
        any: &[
            Pat::TagEnding("Modal"),
            Pat::TagEnding("Dialog"),
            Pat::TagEnding("Drawer"),
            Pat::TagEnding("Sheet"),
        ],
    },
    Row {
        label: "toast calls",
        any: &[Pat::Custom(count_toast_calls)],
    },
    Row {
        label: "Alert / Error / Status components",
        any: &[
            Pat::TagEnding("Alert"),
            Pat::TagEnding("ErrorMessage"),
            Pat::TagEnding("ErrorState"),
            Pat::TagEnding("ErrorBanner"),
            Pat::TagEnding("Banner"),
            Pat::TagEnding("Status"),
        ],
    },
    Row {
        label: "loading markup",
        any: &[
            Pat::TagContaining("Spinner"),
            Pat::TagContaining("Skeleton"),
            Pat::TagContaining("Loader"),
            Pat::TagContaining("Loading"),
        ],
    },
    Row {
        label: "retry wording",
        any: &[Pat::Custom(count_retry_wording)],
    },
];

const STYLES: &[Row] = &[
    Row {
        label: "CSS Modules",
        any: &[Pat::Custom(count_css_modules)],
    },
    Row {
        label: "class strings",
        any: &[
            Pat::WordThen("className", "=\""),
            Pat::WordThen("className", "={"),
            Pat::WordThen("className", "='"),
            Pat::WordThen("className", "=`"),
            Pat::WordThen("class", "=\""),
            Pat::WordThen("class", "={"),
            Pat::WordThen("class", "='"),
            Pat::WordThen("class", "=`"),
        ],
    },
    Row {
        label: "inline style",
        any: &[Pat::WordThen("style", "={")],
    },
    Row {
        label: "styled / css``",
        any: &[
            Pat::WordThen("styled", "."),
            Pat::WordThen("styled", "("),
            Pat::WordThen("css", "`"),
        ],
    },
    Row {
        label: "StyleSheet.create",
        any: &[Pat::Text("StyleSheet.create")],
    },
    Row {
        label: "arbitrary Tailwind values",
        any: &[Pat::Custom(count_arbitrary_values)],
    },
    Row {
        label: "colour literals",
        any: &[
            Pat::Custom(count_quoted_hex_colours),
            Pat::WordThen("rgb", "("),
            Pat::WordThen("rgba", "("),
        ],
    },
];

const MOMENTS: &[Row] = &[
    Row {
        label: "clear() of a cache, store or map",
        any: &[
            Pat::Text(".clear()"),
            Pat::Text("resetQueries()"),
            Pat::Text("resetStore("),
        ],
    },
    Row {
        label: "single entries removed",
        any: &[Pat::Member("removeQueries"), Pat::Member("cancelQueries")],
    },
    Row {
        label: "sign-out calls",
        any: &[Pat::Custom(count_sign_out_calls)],
    },
    Row {
        label: "app or tab goes to the background",
        any: &[
            Pat::Word("AppState"),
            Pat::Text("visibilitychange"),
            Pat::Text("visibilityState"),
            Pat::Text("pagehide"),
        ],
    },
    Row {
        label: "window focus",
        any: &[Pat::Custom(count_focus_listeners)],
    },
    Row {
        label: "connection lost or back",
        any: &[
            Pat::Text("NetInfo"),
            Pat::Text("navigator.onLine"),
            Pat::Custom(count_connection_listeners),
        ],
    },
    Row {
        label: "other tabs",
        any: &[
            Pat::Text("BroadcastChannel"),
            Pat::Custom(count_storage_listeners),
        ],
    },
    Row {
        label: "leaving the page",
        any: &[
            Pat::Text("beforeunload"),
            Pat::Text("useBlocker"),
            Pat::Text("usePreventRemove"),
        ],
    },
    Row {
        label: "feature flags",
        any: &[Pat::Custom(count_feature_flags)],
    },
];

const SHEET_COLOURS: &[Pat] = &[
    Pat::Custom(count_sheet_hex_colours),
    Pat::WordThen("rgb", "("),
    Pat::WordThen("rgba", "("),
];

const TEST_PATTERNS: &[Row] = &[
    Row {
        label: "by role, label or text",
        any: &[Pat::Custom(count_role_queries)],
    },
    Row {
        label: "by test id",
        any: &[
            Pat::Text("ByTestId("),
            Pat::Text("data-testid"),
            Pat::Text("testID"),
        ],
    },
    Row {
        label: "by CSS class",
        any: &[Pat::Custom(count_class_selectors), Pat::Text("toHaveClass")],
    },
    Row {
        label: "module mocks",
        any: &[
            Pat::WordThen("vi", ".mock("),
            Pat::WordThen("jest", ".mock("),
        ],
    },
    Row {
        label: "own test harness or fake framework",
        any: &[Pat::Custom(count_harness_imports)],
    },
    Row {
        label: "fake timers",
        any: &[Pat::Text("useFakeTimers")],
    },
    Row {
        label: "snapshots",
        any: &[
            Pat::Text("toMatchSnapshot"),
            Pat::Text("toMatchInlineSnapshot"),
        ],
    },
    Row {
        label: "skipped",
        any: &[
            Pat::WordThen("it", ".skip"),
            Pat::WordThen("it", ".fixme"),
            Pat::WordThen("it", ".todo"),
            Pat::WordThen("test", ".skip"),
            Pat::WordThen("test", ".fixme"),
            Pat::WordThen("test", ".todo"),
            Pat::WordThen("describe", ".skip"),
            Pat::WordThen("describe", ".fixme"),
            Pat::WordThen("describe", ".todo"),
            Pat::WordThen("xit", "("),
            Pat::WordThen("xdescribe", "("),
        ],
    },
    Row {
        label: "fixed waits",
        any: &[Pat::Custom(count_fixed_waits)],
    },
];

// verus-boundary 698d600190e097e2be727a428c88ca9b974d478f02daba665685e972d7f14150 mechanical: scans the words of one file for `fetch(` that follows no dot and counts them.
fn count_plain_fetch(doc: &Doc) -> usize {
    let bytes = doc.text.as_bytes();
    let mut total = 0usize;
    for &(start, end) in &doc.words {
        let after_dot = start > 0 && bytes[start - 1] == b'.';
        if &doc.text[start..end] == "fetch" && bytes.get(end) == Some(&b'(') && !after_dot {
            total += 1;
        }
    }
    total
}

// verus-boundary 1d55af94f820041f91c7ba1b8a2c507f7edbebd6fcf46f5d10e3bd753e417bc9 mechanical: scans past type arguments that hold no parentheses and returns the offset of the parenthesis right after them, or the offset given when none are written there.
fn after_type_arguments(bytes: &[u8], at: usize) -> usize {
    if bytes.get(at) != Some(&b'<') {
        return at;
    }
    let mut paren = at + 1;
    while paren < bytes.len() && bytes[paren] != b'(' && bytes[paren] != b')' {
        paren += 1;
    }
    if paren < bytes.len() && bytes[paren - 1] == b'>' {
        paren
    } else {
        at
    }
}

// verus-boundary 404b5d7d7e2878f3b1bfa473964c1c15d8d8e7e009d6593b3e258f640809ce2a mechanical: scans the words of one file for `create(` whose first argument is a function or a store middleware and counts them.
fn count_store_create(doc: &Doc) -> usize {
    let bytes = doc.text.as_bytes();
    let mut total = 0usize;
    for &(start, end) in &doc.words {
        if &doc.text[start..end] != "create" {
            continue;
        }
        let mut open = after_type_arguments(bytes, end);
        if bytes.get(open) == Some(&b')') {
            open += 1;
        }
        if bytes.get(open) != Some(&b'(') {
            continue;
        }
        let argument = &bytes[skip_spaces(bytes, open + 1)..];
        if argument.starts_with(b"(")
            || argument.starts_with(b"persist")
            || argument.starts_with(b"devtools")
            || argument.starts_with(b"immer")
        {
            total += 1;
        }
    }
    total
}

// verus-boundary b1712b4e9be5b002e529af9176a2a902fe94b2f4245656a448ff9fd1eadc8123 mechanical: scans one file for assignments to `location.href`, `location.hash` or `location.search`, leaving out comparisons, and counts them.
fn count_location_writes(doc: &Doc) -> usize {
    let bytes = doc.text.as_bytes();
    let mut total = 0usize;
    for (found, object) in doc.text.match_indices("location.") {
        let field = &bytes[found + object.len()..];
        let length = if field.starts_with(b"href") || field.starts_with(b"hash") {
            4
        } else if field.starts_with(b"search") {
            6
        } else {
            continue;
        };
        let assign = skip_spaces(bytes, found + object.len() + length);
        if bytes.get(assign) == Some(&b'=') && bytes.get(assign + 1) != Some(&b'=') {
            total += 1;
        }
    }
    total
}

// verus-boundary 79685c24e2836ca77bcf5fe670de94a70f2568db2112c63ef09cd4610e88dbf8 mechanical: scans the words of one file for `toast(` and `toast.name(` calls and counts them.
fn count_toast_calls(doc: &Doc) -> usize {
    let bytes = doc.text.as_bytes();
    let mut total = 0usize;
    let mut index = 0usize;
    while index < doc.words.len() {
        let (_, end) = doc.words[index];
        let method = doc.words.get(index + 1).copied();
        index += 1;
        if word_at(doc, index - 1) != "toast" {
            continue;
        }
        if bytes.get(end) == Some(&b'(') {
            total += 1;
            continue;
        }
        let Some((method_start, method_end)) = method else {
            continue;
        };
        if bytes[end] == b'.' && method_start == end + 1 && bytes.get(method_end) == Some(&b'(') {
            total += 1;
            index += 1;
        }
    }
    total
}

// verus-boundary 66a9d08e9b790c8300c71bcc2d73503ea8c801e7ef97f4e691b9283916bbaee1 mechanical: scans for the first of these phrases that the text holds at an offset and returns its length.
fn phrase_at(bytes: &[u8], at: usize, phrases: &[&str]) -> Option<usize> {
    let rest = bytes.get(at..)?;
    phrases
        .iter()
        .find(|phrase| rest.starts_with(phrase.as_bytes()))
        .map(|phrase| phrase.len())
}

// verus-boundary f480a481a0050e2c8949900ef6bf99c05f21b25162a165d39117784938b8ed9c mechanical: scans whether retry wording starts at an offset, as the only text between two tags or as a whole quoted text, and returns the offset after it.
fn retry_wording_end(bytes: &[u8], at: usize) -> Option<usize> {
    if bytes[at] == b'>' {
        let phrase = skip_spaces(bytes, at + 1);
        let close = skip_spaces(
            bytes,
            phrase + phrase_at(bytes, phrase, &RETRY_BETWEEN_TAGS)?,
        );
        if bytes.get(close) == Some(&b'<') {
            return Some(close + 1);
        }
        return None;
    }
    let close = at + 1 + phrase_at(bytes, at + 1, &RETRY_QUOTED)?;
    if matches!(bytes.get(close), Some(b'\'' | b'"')) {
        return Some(close + 1);
    }
    None
}

// verus-boundary 42a2e04c20392549c28d8d98d132d01bdbb0bdbbbeb49e2e220105eae798dc99 mechanical: scans the lower-case text of one file for retry wording between two tags or as a quoted text and counts it.
fn count_retry_wording(doc: &Doc) -> usize {
    let bytes = doc.lower.as_bytes();
    let mut total = 0usize;
    let mut at = 0usize;
    while at < bytes.len() {
        if !matches!(bytes[at], b'>' | b'\'' | b'"') {
            at += 1;
            continue;
        }
        match retry_wording_end(bytes, at) {
            Some(end) => {
                total += 1;
                at = end;
            }
            None => at += 1,
        }
    }
    total
}

// verus-boundary da72fb7677aa40c310cbe54788d94abd5343ab27a0c82e51943541aab4e59465 mechanical: scans the words of one file for `className={styles.` and its spellings, the way CSS Modules are applied, and counts them.
fn count_css_modules(doc: &Doc) -> usize {
    let bytes = doc.text.as_bytes();
    let mut total = 0usize;
    for &(start, end) in &doc.words {
        let word = &doc.text[start..end];
        let named = word.ends_with("style")
            || word.ends_with("Style")
            || word.ends_with("styles")
            || word.ends_with("Styles");
        if named && bytes.get(end) == Some(&b'.') && bytes[..start].ends_with(b"className={") {
            total += 1;
        }
    }
    total
}

// verus-boundary 8ce2498bf719f404f2bbe53caa51471419003c2dca4e4994717f83529e138d5c Scans backward whether a run of lower-case letters and hyphens that begins at a word boundary ends at an offset, taking the word bytes from is_word_byte.
fn utility_name_before(bytes: &[u8], end: usize) -> bool {
    let mut start = end;
    let mut letters = false;
    let mut hyphens = false;
    while start > 0 && (bytes[start - 1].is_ascii_lowercase() || bytes[start - 1] == b'-') {
        start -= 1;
        if bytes[start] == b'-' {
            hyphens = true;
        } else {
            letters = true;
        }
        if letters && hyphens {
            return true;
        }
    }
    if start == end {
        return false;
    }
    let word_before = start > 0 && is_word_byte(bytes[start - 1]);
    letters != word_before
}

// verus-boundary 1feff3aa15c437351034159f5cd8bf402198b8a13f94048d0723f8f6b0a58d91 Scans one file for Tailwind classes with a value in square brackets, such as `w-[10px]`, and counts them, taking white space from is_space_byte.
fn count_arbitrary_values(doc: &Doc) -> usize {
    let bytes = doc.text.as_bytes();
    let mut total = 0usize;
    let mut resume = 0usize;
    // The first `]` or white space at or after the value looked at last, kept so that
    // values that overlap are read once.
    let mut stop = 0usize;
    for (hyphen, _) in doc.text.match_indices("-[") {
        if hyphen < resume || !utility_name_before(bytes, hyphen) {
            continue;
        }
        let value = hyphen + 2;
        if stop < value {
            stop = value;
            while stop < bytes.len() && bytes[stop] != b']' && !is_space_byte(bytes[stop]) {
                stop += 1;
            }
        }
        if stop > value && bytes.get(stop) == Some(&b']') {
            total += 1;
            resume = stop + 1;
        }
    }
    total
}

// verus-boundary 9a6188e5c64a0cc21eb40d5e47c707cbf2ab1a808baa40252ccde249f96913e6 Scans the words of one text for hex colours after `#` and counts them, taking the digits from is_hex_byte and white space from is_space_byte; `opened` asks for a quote, white space or `(` before the `#`.
fn count_hex_colours(doc: &Doc, opened: bool) -> usize {
    let bytes = doc.text.as_bytes();
    let mut total = 0usize;
    for &(start, end) in &doc.words {
        if start == 0 || bytes[start - 1] != b'#' || end - start < 3 || end - start > 8 {
            continue;
        }
        if !bytes[start..end].iter().all(|byte| is_hex_byte(*byte)) {
            continue;
        }
        let opener = start.checked_sub(2).is_some_and(|at| {
            matches!(bytes[at], b'\'' | b'"' | b'`' | b'(') || is_space_byte(bytes[at])
        });
        if opener || !opened {
            total += 1;
        }
    }
    total
}

// verus-boundary 7d6e880d1e79d5b7a84a085267595e23a1c974c57b0b145e751a70ae3ebd95cb mechanical: scans one source file for hex colours written after a quote, white space or `(` and counts them.
fn count_quoted_hex_colours(doc: &Doc) -> usize {
    count_hex_colours(doc, true)
}

// verus-boundary 4623b942a849ae9befccb5eaaed5b12b12d65e97d4cc866d131dce01094e5532 mechanical: scans one style sheet for hex colours wherever they are written and counts them.
fn count_sheet_hex_colours(doc: &Doc) -> usize {
    count_hex_colours(doc, false)
}

// verus-boundary a69a75ed3c8a3e6ba10be65feeacbc042412db54355d5ef165e2c4b520d73b0f mechanical: scans the lower-case words of one file for calls whose name starts with logout, log_out, signout or sign_out and counts them.
fn count_sign_out_calls(doc: &Doc) -> usize {
    let bytes = doc.lower.as_bytes();
    let mut total = 0usize;
    for &(start, end) in &doc.words {
        let word = &doc.lower[start..end];
        let named = SIGN_OUT_STARTS.iter().any(|name| word.starts_with(name));
        if named && bytes.get(end) == Some(&b'(') {
            total += 1;
        }
    }
    total
}

// verus-boundary 37e9316cae1dca6af9c82b81a522063a93699ce3a7459e2f7f99d2d8cb12caea mechanical: scans one file for `addEventListener(` whose first argument is a quoted event name that starts with one of these names and counts them.
fn count_listeners(doc: &Doc, events: &[&str]) -> usize {
    let bytes = doc.text.as_bytes();
    let mut total = 0usize;
    for (found, call) in doc.text.match_indices("addEventListener(") {
        let quote = skip_spaces(bytes, found + call.len());
        if !matches!(bytes.get(quote), Some(b'\'' | b'"')) {
            continue;
        }
        let name = &bytes[quote + 1..];
        if events
            .iter()
            .any(|event| name.starts_with(event.as_bytes()))
        {
            total += 1;
        }
    }
    total
}

// verus-boundary 890f1c3476170af5bd3b319967909f12211f62fa8ae4d9f28ef64068ca98e72a mechanical: scans one file for listeners on window focus and counts them.
fn count_focus_listeners(doc: &Doc) -> usize {
    count_listeners(doc, &["focus"])
}

// verus-boundary 0c5d0c0e93efaf07787551d75afe5e0f97aecdb7e74363dd3ca75f8ee15cc620 mechanical: scans one file for listeners on the connection going away or coming back and counts them.
fn count_connection_listeners(doc: &Doc) -> usize {
    count_listeners(doc, &["online", "offline"])
}

// verus-boundary 9da32eee4eb24c11073751f1c424d619764a18d74883598d3458d95997070c8a mechanical: scans one file for listeners on storage changes made by other tabs and counts them.
fn count_storage_listeners(doc: &Doc) -> usize {
    count_listeners(doc, &["storage"])
}

// verus-boundary a04e10d77d63a20c67c7a760cbe87b19f3de6743c44b2ed349b86b9345b51d55 mechanical: scans the lower-case words of one file for feature flag names, a `use…flag…` hook, isFeatureEnabled, featureFlag(s) or feature_flag(s), and counts them.
fn count_feature_flags(doc: &Doc) -> usize {
    let mut total = 0usize;
    for &(start, end) in &doc.words {
        let word = &doc.lower[start..end];
        let hook = word
            .strip_prefix("use")
            .is_some_and(|rest| rest.contains("flag"));
        let named = matches!(
            word,
            "isfeatureenabled" | "featureflag" | "featureflags" | "feature_flag" | "feature_flags"
        );
        if hook || named {
            total += 1;
        }
    }
    total
}

// verus-boundary 976cdaf6a85dcf606a79ceb2d0e8d1f84bf9e5a8c7ab1f87a4fb9586b3ce6c9c mechanical: checks whether a word is a Testing Library query by role, label text, text or placeholder text, such as `findAllByRole`.
fn is_text_query(word: &str) -> bool {
    let Some(rest) = word
        .strip_prefix("get")
        .or_else(|| word.strip_prefix("find"))
        .or_else(|| word.strip_prefix("query"))
    else {
        return false;
    };
    let rest = rest.strip_prefix("All").unwrap_or(rest);
    matches!(
        rest.strip_prefix("By"),
        Some("Role" | "LabelText" | "Text" | "PlaceholderText")
    )
}

// verus-boundary 4915ad49fa78aa5a759674973677a6bc811280f4e49da75fddf663f132ca3db3 mechanical: scans one test file for queries by role, label or text and counts them; `getByRole` and `getByLabel` count wherever they are written, the other queries as calls.
fn count_role_queries(doc: &Doc) -> usize {
    let bytes = doc.text.as_bytes();
    let mut total = doc.text.matches("getByRole").count() + doc.text.matches("getByLabel").count();
    for &(start, end) in &doc.words {
        let word = &doc.text[start..end];
        // The two names counted above as text are not counted a second time as calls.
        let counted = word == "getByRole" || word == "getByLabelText";
        if bytes.get(end) == Some(&b'(') && !counted && is_text_query(word) {
            total += 1;
        }
    }
    total
}

// verus-boundary 9d99ab26be6138eb97205c3fead0e1f11068db4949a03f751b7194b530181a08 mechanical: scans one test file for selector calls (`locator(`, `querySelector(`, `$(`, `closest(`) whose quoted first argument holds a `.class` and counts them.
fn count_class_selectors(doc: &Doc) -> usize {
    let bytes = doc.text.as_bytes();
    let mut total = 0usize;
    let mut resume = 0usize;
    for (open, _) in doc.text.match_indices('(') {
        let before = &bytes[..open];
        let named = SELECTOR_CALLS
            .iter()
            .any(|name| before.ends_with(name.as_bytes()));
        let quote = skip_spaces(bytes, open + 1);
        if open < resume || !named || !matches!(bytes.get(quote), Some(b'\'' | b'"' | b'`')) {
            continue;
        }
        let mut at = quote + 1;
        let mut class_end = None;
        while at < bytes.len() && !matches!(bytes[at], b'\'' | b'"' | b'`') {
            if bytes[at] == b'.' && bytes.get(at + 1).is_some_and(u8::is_ascii_alphabetic) {
                class_end = Some(at + 2);
            }
            at += 1;
        }
        if let Some(end) = class_end {
            total += 1;
            resume = end;
        }
    }
    total
}

// verus-boundary ba40a63892a6e4738da4937ed801b8106f6e5489f7756797a7066c6a4fdc3f86 mechanical: scans the lower-case text of one test file for imports whose quoted source names a harness, a fake or mock React, a test renderer or a shim and counts them.
fn count_harness_imports(doc: &Doc) -> usize {
    let bytes = doc.lower.as_bytes();
    let mut total = 0usize;
    let mut resume = 0usize;
    for (found, word) in doc.lower.match_indices("from") {
        let after = found + word.len();
        let quote = skip_spaces(bytes, after);
        if found < resume || quote == after || !matches!(bytes.get(quote), Some(b'\'' | b'"')) {
            continue;
        }
        let mut close = quote + 1;
        while close < bytes.len() && bytes[close] != b'\'' && bytes[close] != b'"' {
            close += 1;
        }
        if close == bytes.len() {
            continue;
        }
        let source = &doc.lower[quote + 1..close];
        if HARNESS_WORDS.iter().any(|part| source.contains(part)) {
            total += 1;
            resume = close + 1;
        }
    }
    total
}

// verus-boundary ca40e3dd66dfd600758889aa60174850150afd8f6c893ce0a326d63857d609fe mechanical: scans one test file for `waitForTimeout(` and for `setTimeout(` whose text after the first comma is a number of three or more digits and counts them.
fn count_fixed_waits(doc: &Doc) -> usize {
    let bytes = doc.text.as_bytes();
    let mut total = 0usize;
    let mut resume = 0usize;
    // The first comma at or after the arguments looked at last, kept so that calls without
    // a comma between them are read once.
    let mut comma = 0usize;
    for (found, call) in doc.text.match_indices("Timeout(") {
        let before = &bytes[..found];
        let arguments = found + call.len();
        if before.ends_with(b"waitFor") {
            if found - 7 >= resume {
                total += 1;
                resume = arguments;
            }
            continue;
        }
        if !before.ends_with(b"set") || found - 3 < resume {
            continue;
        }
        if comma < arguments {
            comma = arguments;
            while comma < bytes.len() && bytes[comma] != b',' {
                comma += 1;
            }
        }
        if comma == arguments || comma == bytes.len() {
            continue;
        }
        let number = skip_spaces(bytes, comma + 1);
        let mut end = number;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end - number >= 3 && bytes.get(end) == Some(&b')') {
            total += 1;
            resume = end + 1;
        }
    }
    total
}

// verus-boundary 14370c810f93b6772886af1f980ece67b479088667eeece3253df35c6f887f5a Parses the quoted first part of a query key written as `: ['name'` after an offset and returns it with the offset after its closing quote, taking the word bytes from is_word_byte.
fn query_key_after(doc: &Doc, end: usize) -> Option<(&str, usize)> {
    let bytes = doc.text.as_bytes();
    let colon = skip_spaces(bytes, end);
    if bytes.get(colon) != Some(&b':') {
        return None;
    }
    let bracket = skip_spaces(bytes, colon + 1);
    if bytes.get(bracket) != Some(&b'[') {
        return None;
    }
    let quote = skip_spaces(bytes, bracket + 1);
    if !matches!(bytes.get(quote), Some(b'\'' | b'"')) {
        return None;
    }
    let mut close = quote + 1;
    while close < bytes.len()
        && (is_word_byte(bytes[close]) || matches!(bytes[close], b':' | b'.' | b'/' | b'-'))
    {
        close += 1;
    }
    if close == quote + 1 || !matches!(bytes.get(close), Some(b'\'' | b'"')) {
        return None;
    }
    Some((&doc.text[quote + 1..close], close + 1))
}

// verus-boundary 938b367ecaa2b3438ab389668a65c7ce8fa248dbcf2c6574f0e2194537873b2d mechanical: scans one file for query keys written in place and collects their first parts, and the parts that have a user or account word after them before the next `]`.
fn collect_query_keys(doc: &Doc, keys: &mut BTreeMap<String, usize>, owned: &mut BTreeSet<String>) {
    let bytes = doc.text.as_bytes();
    let mut gap = 0usize;
    // The first key since the last `]` and the offset after its closing quote. Only this
    // key can be tied to an owner word: the reference pattern matches no later key before
    // the same bracket.
    let mut waiting: Option<(usize, &str)> = None;
    let mut key_seen = false;
    for &(start, end) in &doc.words {
        if bytes[gap..start].contains(&b']') {
            waiting = None;
            key_seen = false;
        }
        gap = end;
        let word = &doc.text[start..end];
        if KEY_OWNERS.iter().any(|owner| word.starts_with(owner)) {
            if let Some((from, key)) = waiting {
                if from <= start {
                    owned.insert(key.to_owned());
                    waiting = None;
                }
            }
        }
        if word != "queryKey" {
            continue;
        }
        if let Some((key, after)) = query_key_after(doc, end) {
            *keys.entry(key.to_owned()).or_insert(0) += 1;
            if !key_seen {
                waiting = Some((after, key));
                key_seen = true;
            }
        }
    }
}

// verus-boundary 7437267a149fc9bd9cbe69d3cc771ecd3f3bf5a8ae6fd1d7bdefa84e785c3742 mechanical: scans the words of one file for `.post(` calls, with or without type arguments, and counts them.
fn count_post_calls(doc: &Doc) -> usize {
    let bytes = doc.text.as_bytes();
    let mut total = 0usize;
    for &(start, end) in &doc.words {
        let member = start > 0 && bytes[start - 1] == b'.';
        if member && &doc.text[start..end] == "post" && call_follows(bytes, skip_spaces(bytes, end))
        {
            total += 1;
        }
    }
    total
}

// verus-boundary 29117918c6e28e1b6557f5f5872b173553fe9910041a1c8f42676b0fb7cadaa6 mechanical: scans one file and checks whether it writes a request option `method: 'POST'`.
fn names_post_method(doc: &Doc) -> bool {
    let bytes = doc.text.as_bytes();
    for (found, word) in doc.text.match_indices("method") {
        let colon = skip_spaces(bytes, found + word.len());
        if bytes.get(colon) != Some(&b':') {
            continue;
        }
        let quote = skip_spaces(bytes, colon + 1);
        if matches!(bytes.get(quote), Some(b'\'' | b'"')) && bytes[quote + 1..].starts_with(b"POST")
        {
            return true;
        }
    }
    false
}

// verus-boundary 0adf1e9aa729e0af859d20d23aeeeb58ba77238df87171a6d9adca8f46d091bb mechanical: scans the lower-case text of one file and checks whether it names a request id or an idempotency key.
fn names_request_id(doc: &Doc) -> bool {
    REQUEST_ID_WORDS.iter().any(|word| doc.lower.contains(word))
}

// verus-boundary 2506ab99c05ffea49ad2c0394e1e2862ac6352ff66426f3617a4befc7f0a4067 mechanical: checks whether a word reads like a hook name, `use` and then an upper-case letter.
fn is_hook_name(word: &str) -> bool {
    word.strip_prefix("use")
        .and_then(|rest| rest.bytes().next())
        .is_some_and(|byte| byte.is_ascii_uppercase())
}

// verus-boundary 7bc6d3ce26bf29333b9fcaf35192f84fdb5a86688dc0fce48ed1d967dc527901 mechanical: scans the words of one file for exported functions and constants named like hooks and collects the first file that exports each.
fn collect_hook_homes<'a>(path: &'a str, doc: &'a Doc, homes: &mut Homes<'a>) {
    for index in 0..doc.words.len() {
        if word_at(doc, index) != "export" || !next_word_after_space(doc, index) {
            continue;
        }
        let mut at = index + 1;
        for optional in ["default", "async"] {
            if word_at(doc, at) == optional && next_word_after_space(doc, at) {
                at += 1;
            }
        }
        let keyword = word_at(doc, at);
        if (keyword != "function" && keyword != "const") || !next_word_after_space(doc, at) {
            continue;
        }
        let name = word_at(doc, at + 1);
        if is_hook_name(name) {
            homes.entry(name).or_insert(path);
        }
    }
}

// verus-boundary 8faaaaad507744d0a69b68fda1bbb2b6f4222f06482b5ed3559a8c59ed11bd18 mechanical: scans the words of one file and collects the hook names it calls, with or without type arguments.
fn called_hooks(doc: &Doc) -> BTreeSet<&str> {
    let bytes = doc.text.as_bytes();
    let mut names = BTreeSet::new();
    for &(start, end) in &doc.words {
        let word = &doc.text[start..end];
        if is_hook_name(word) && call_follows(bytes, skip_spaces(bytes, end)) {
            names.insert(word);
        }
    }
    names
}

// verus-boundary 26ab07f41bfc4a48ee5e62c60fb128c5a1d81a64fdb439e49c473d01263ccb2d mechanical: iterates over the source files and collects, for each exported hook, the other files that call it.
fn collect_hook_callers<'a>(tree: &'a Tree, homes: &Homes<'a>) -> Callers<'a> {
    let mut callers: Callers<'a> = BTreeMap::new();
    for (path, file) in &tree.code {
        for name in called_hooks(&file.doc) {
            if homes.get(name).is_some_and(|home| *home != path.as_str()) {
                callers.entry(name).or_default().insert(path.as_str());
            }
        }
    }
    callers
}

// verus-boundary c9356912601ea4674018f3159a6b6ba45d1ed3dbc60a710f82bbf37b6d9414a2 mechanical: scans the words of one file for `const Name = createContext` declarations, with or without a type annotation and a `React.` prefix, and collects the names.
fn declared_contexts(doc: &Doc) -> Vec<&str> {
    let bytes = doc.text.as_bytes();
    let mut names = Vec::new();
    let mut resume = 0usize;
    // The first `=` at or after the annotation looked at last, kept so that declarations
    // without a value are read once.
    let mut equals = 0usize;
    for index in 0..doc.words.len() {
        let keyword = word_at(doc, index);
        if doc.words[index].0 < resume
            || (keyword != "const" && keyword != "let")
            || !next_word_after_space(doc, index)
        {
            continue;
        }
        let (name_start, name_end) = doc.words[index + 1];
        let mut assign = skip_spaces(bytes, name_end);
        if bytes.get(assign) == Some(&b':') {
            let annotation = assign + 1;
            if equals < annotation {
                equals = annotation;
                while equals < bytes.len() && bytes[equals] != b'=' {
                    equals += 1;
                }
            }
            if equals == annotation {
                continue;
            }
            assign = equals;
        }
        if bytes.get(assign) != Some(&b'=') {
            continue;
        }
        let mut value = skip_spaces(bytes, assign + 1);
        if bytes[value..].starts_with(b"React.") {
            value += "React.".len();
        }
        if bytes[value..].starts_with(b"createContext") {
            names.push(&doc.text[name_start..name_end]);
            resume = value + "createContext".len();
        }
    }
    names
}

// verus-boundary 9d2c5b1f6d19814de48e37f4d558d742395d7f152e9447dca80c0ba73771d375 mechanical: scans the words of one file and collects the names it reads through `use(Name` or `useContext(Name`.
fn read_contexts(doc: &Doc) -> BTreeSet<&str> {
    let bytes = doc.text.as_bytes();
    let mut names = BTreeSet::new();
    // A name that was read is not looked at again as a reader, as in `use(use(Name))`.
    let mut resume = 0usize;
    for index in 0..doc.words.len() {
        let (reader_start, end) = doc.words[index];
        let reader = word_at(doc, index);
        let Some(&(start, name_end)) = doc.words.get(index + 1) else {
            break;
        };
        if reader_start < resume
            || (reader != "use" && reader != "useContext")
            || bytes[end] != b'('
        {
            continue;
        }
        if start == skip_spaces(bytes, end + 1) && bytes[start].is_ascii_alphabetic() {
            names.insert(&doc.text[start..name_end]);
            resume = name_end;
        }
    }
    names
}

// verus-boundary 1c1c005f0fb5ce00bc29a80cc86f69020ec42be197187518af320dad916f8cda mechanical: scans the rest of the line after a word for a `lazy(` or `dynamic(` call.
fn line_loads_lazily(doc: &Doc, index: usize) -> bool {
    let bytes = doc.text.as_bytes();
    let mut gap = doc.words[index].1;
    for &(start, end) in &doc.words[index + 1..] {
        if bytes[gap..start].contains(&b'\n') {
            return false;
        }
        let word = &doc.text[start..end];
        if (word == "lazy" || word == "dynamic") && bytes.get(end) == Some(&b'(') {
            return true;
        }
        gap = end;
    }
    false
}

// verus-boundary ae59c9048adbda189cb1ba9a4bb2b218cbb49ce34272ab4610920abf85ae2b88 mechanical: scans the words of one file for functions, constants and classes declared at the start of a line, leaving out short names and lines that load lazily, and collects the names.
fn top_level_names(doc: &Doc) -> Vec<&str> {
    let bytes = doc.text.as_bytes();
    let mut names = Vec::new();
    // A declaration that runs over several lines is read once, from its first line.
    let mut resume = 0usize;
    for index in 0..doc.words.len() {
        let (start, _) = doc.words[index];
        if start < resume || (start > 0 && bytes[start - 1] != b'\n') {
            continue;
        }
        let mut at = index;
        for optional in ["export", "default", "async"] {
            if word_at(doc, at) == optional && next_word_after_space(doc, at) {
                at += 1;
            }
        }
        let keyword = word_at(doc, at);
        if !matches!(keyword, "function" | "const" | "class") || !next_word_after_space(doc, at) {
            continue;
        }
        let name = word_at(doc, at + 1);
        let long = name.len() >= 6 && name.as_bytes()[0].is_ascii_alphabetic();
        if long && !line_loads_lazily(doc, at + 1) {
            names.push(name);
            resume = doc.words[at + 1].1;
        }
    }
    names
}

// verus-boundary 64fc1f0af8f556522ab7a5d1b0601a387b56b11de207156e5a620f5cbc17c643 mechanical: iterates over the rows of one pattern table, formats the rows whose pattern occurs and writes the table.
fn render_rows(title: &str, rows: &[Row], docs: &[&Doc], out: &mut String) {
    let mut cells: Vec<Vec<String>> = Vec::new();
    for row in rows {
        let (uses, files) = count_in(docs.iter().copied(), row.any);
        if uses > 0 {
            cells.push(vec![
                row.label.to_owned(),
                uses.to_string(),
                files.to_string(),
            ]);
        }
    }
    line(out, &format!("### {title}\n"));
    line(out, &table(&cells, &["pattern", "uses", "files"]));
}

// verus-boundary d917b5a77588eb3439bdc65b8fc2bbbf13d82a58b66c2a168bf8064ef412cef9 mechanical: collects the first parts of the query keys written in place and writes one line that names those never seen with a user or account word.
fn render_query_keys(tree: &Tree, out: &mut String) {
    let mut keys: BTreeMap<String, usize> = BTreeMap::new();
    let mut owned: BTreeSet<String> = BTreeSet::new();
    for file in tree.code.values() {
        collect_query_keys(&file.doc, &mut keys, &mut owned);
    }
    if keys.is_empty() {
        return;
    }
    let bare: Vec<String> = most_common(&keys, usize::MAX)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| !owned.contains(name))
        .collect();
    let shown: Vec<String> = bare.iter().take(BARE_KEYS_SHOWN).cloned().collect();
    line(
        out,
        &format!(
            "- Query keys written in place: {} different first parts, {} of them never together with a user or account: {}. Harmless only if a change of account clears the whole cache.\n",
            keys.len(),
            bare.len(),
            code_list(&shown, "none")
        ),
    );
}

// verus-boundary d70230ee9e1db7a328206bce57f6d7a3961071631988cd7bbf026ac2d4250071 mechanical: collects the files that send POST and writes one line that names those without a request id or idempotency key, the ones with the most `.post(` calls first.
fn render_post_writers(tree: &Tree, out: &mut String) {
    let mut writers = 0usize;
    let mut unmarked: Vec<(usize, &str)> = Vec::new();
    for (path, file) in &tree.code {
        let posts = count_post_calls(&file.doc);
        if posts == 0 && !names_post_method(&file.doc) {
            continue;
        }
        writers += 1;
        if !names_request_id(&file.doc) {
            unmarked.push((posts, path.as_str()));
        }
    }
    if writers == 0 {
        return;
    }
    unmarked.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(right.1)));
    let shown: Vec<String> = unmarked
        .iter()
        .take(UNMARKED_WRITERS_SHOWN)
        .map(|(_, path)| (*path).to_owned())
        .collect();
    line(
        out,
        &format!(
            "- Files that send POST: {}; {} of them name no request id or idempotency key, for example {}. Look first at those that send, create or pay, and check whether a shared function adds the id for them.\n",
            writers,
            unmarked.len(),
            code_list(&shown, "none")
        ),
    );
}

// verus-boundary 764393bd51acd041642b630b24aa5a0d926b63a8c0661ad4f571a38c271049ce Formats the table of own hooks with a general data name, the most called first, and delegates which hooks are listed to occurs_repeatedly.
fn render_general_hooks(homes: &Homes<'_>, callers: &Callers<'_>, top: usize, out: &mut String) {
    let mut rows: Vec<(&str, usize, &str)> = Vec::new();
    for (name, home) in homes {
        let files = callers.get(name).map_or(0, BTreeSet::len);
        let general = GENERAL_HOOK_ENDINGS
            .iter()
            .any(|ending| name.ends_with(ending));
        if general && occurs_repeatedly(files) {
            rows.push((name, files, home));
        }
    }
    rows.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(right.0)));
    let cells: Vec<Vec<String>> = rows
        .iter()
        .take(top.saturating_mul(2))
        .map(|(name, files, home)| vec![(*name).to_owned(), files.to_string(), (*home).to_owned()])
        .collect();
    line(
        out,
        "Own hooks whose name says \"read\", \"load\" or \"send\" (several general ones side by side mean several ways):\n",
    );
    line(
        out,
        &table(&cells, &["hook", "used in files", "defined in"]),
    );
}

// verus-boundary 24401cc0e6aff95c04bf5fe98da3a715dbe0bf98013d1e21abbff1ef86f325b6 Collects the state, effect and ref hooks of each file, formats the files that hold the most and delegates which of them are listed to is_state_heavy.
fn render_state_heavy(tree: &Tree, top: usize, out: &mut String) {
    let mut rows: Vec<(usize, usize, usize, usize, &str)> = Vec::new();
    for (path, file) in &tree.code {
        let state = count_row(&file.doc, &[Pat::Word("useState"), Pat::Word("useReducer")]);
        let effects = count_row(
            &file.doc,
            &[Pat::Word("useEffect"), Pat::Word("useLayoutEffect")],
        );
        let refs = count_row(&file.doc, &[Pat::Word("useRef")]);
        rows.push((state, effects, refs, line_count(&file.doc.text), path));
    }
    rows.sort_by(|left, right| {
        (right.0 + right.1 + right.2)
            .cmp(&(left.0 + left.1 + left.2))
            .then_with(|| left.4.cmp(right.4))
    });
    let cells: Vec<Vec<String>> = rows
        .iter()
        .take(top)
        .filter(|row| is_state_heavy(row.0, row.1, row.2))
        .map(|row| {
            vec![
                row.4.to_owned(),
                row.0.to_string(),
                row.1.to_string(),
                row.2.to_string(),
                row.3.to_string(),
            ]
        })
        .collect();
    line(
        out,
        "Files holding the most state (candidates for \"one component owns everything\"):\n",
    );
    line(
        out,
        &table(&cells, &["file", "state", "effects", "refs", "lines"]),
    );
}

// verus-boundary 46aebc57a1fcab8421e0e279c66cb0e84f9ca7aae99447e355f667f4f009cdfa mechanical: collects the contexts each file declares and the files that read them, directly or through a hook of the declaring file, and writes the table of the most read ones.
fn render_contexts(
    tree: &Tree,
    homes: &Homes<'_>,
    callers: &Callers<'_>,
    top: usize,
    out: &mut String,
) {
    let mut hooks_of: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (name, home) in homes {
        hooks_of.entry(home).or_default().push(name);
    }
    let mut read_by: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (path, file) in &tree.code {
        for name in read_contexts(&file.doc) {
            read_by.entry(name).or_default().insert(path.as_str());
        }
    }
    let mut rows: Vec<(&str, usize, &str)> = Vec::new();
    for (path, file) in &tree.code {
        let path = path.as_str();
        for name in declared_contexts(&file.doc) {
            let mut readers: BTreeSet<&str> = read_by.get(name).cloned().unwrap_or_default();
            if readers.contains(path) {
                for hook in hooks_of.get(path).into_iter().flatten() {
                    readers.extend(callers.get(hook).into_iter().flatten().copied());
                }
            }
            readers.remove(path);
            rows.push((name, readers.len(), path));
        }
    }
    rows.sort_by(|left, right| {
        right
            .1
            .cmp(&left.1)
            .then_with(|| left.0.cmp(right.0))
            .then_with(|| left.2.cmp(right.2))
    });
    let cells: Vec<Vec<String>> = rows
        .iter()
        .take(top)
        .map(|(name, readers, path)| {
            vec![(*name).to_owned(), readers.to_string(), (*path).to_owned()]
        })
        .collect();
    line(
        out,
        "Contexts by number of reading files (check how often the value changes):\n",
    );
    line(
        out,
        &table(&cells, &["context", "read in files", "defined in"]),
    );
}

// verus-boundary cf06b9d59de168c77ec7f406af7d71123ddc34200b17075c6d66febf4d27f28a Collects the names declared at the top level of each file, formats those declared in the most files and delegates which names are listed to occurs_repeatedly.
fn render_repeated_names(tree: &Tree, top: usize, out: &mut String) {
    let mut files_of: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (path, file) in &tree.code {
        for name in top_level_names(&file.doc) {
            files_of.entry(name).or_default().insert(path.as_str());
        }
    }
    let mut repeated: Vec<(&str, &BTreeSet<&str>)> = Vec::new();
    for (name, files) in &files_of {
        if occurs_repeatedly(files.len()) {
            repeated.push((name, files));
        }
    }
    repeated.sort_by(|left, right| {
        right
            .1
            .len()
            .cmp(&left.1.len())
            .then_with(|| left.0.cmp(right.0))
    });
    let cells: Vec<Vec<String>> = repeated
        .iter()
        .take(top)
        .map(|(name, files)| {
            let places: Vec<&str> = files.iter().take(NAME_FILES_SHOWN).copied().collect();
            vec![
                (*name).to_owned(),
                files.len().to_string(),
                places.join(", "),
            ]
        })
        .collect();
    line(
        out,
        &format!(
            "The same name defined at the top level of several files, exported or not ({} names; `Props` and the like mean nothing):\n",
            repeated.len()
        ),
    );
    line(out, &table(&cells, &["name", "files", "where"]));
}

// verus-boundary e38730fcf6ad0c45b9f04d2fdd808cb22f1814101bad38f7210b00bd37bdc78a mechanical: summarizes the style sheets in one line: global sheets and their lines, CSS Modules, colour literals and `!important`.
fn render_sheets(tree: &Tree, out: &mut String) {
    if tree.styles.is_empty() {
        return;
    }
    let mut global = 0usize;
    let mut global_lines = 0usize;
    let mut sheets: Vec<Doc> = Vec::new();
    for (path, text) in &tree.styles {
        if !path.contains(".module.") {
            global += 1;
            global_lines += line_count(text);
        }
        sheets.push(prepare(text.clone()));
    }
    let (colours, _) = count_in(sheets.iter(), SHEET_COLOURS);
    let (important, _) = count_in(sheets.iter(), &[Pat::Text("!important")]);
    line(
        out,
        &format!(
            "- {} global sheets ({} lines), {} CSS Modules, {} colour literals, {} `!important`.\n",
            global,
            global_lines,
            tree.styles.len() - global,
            colours,
            important
        ),
    );
}

// verus-boundary 2034e63897af3a38144e2dfed6b6c5dff20097b91eb6e346b041bfda81d621d7 mechanical: writes the section on how many ways the source does the same thing: its pattern tables and the lists of keys, hooks, state, contexts, names and style sheets between them.
pub fn render_variants(tree: &Tree, top: usize, out: &mut String) {
    let docs: Vec<&Doc> = tree.code.values().map(|file| &file.doc).collect();
    line(out, "## 3. How many ways the same thing is done\n");
    render_rows("Reading and writing server data", SERVER_DATA, &docs, out);
    render_query_keys(tree, out);
    render_post_writers(tree, out);
    let mut homes: Homes<'_> = BTreeMap::new();
    for (path, file) in &tree.code {
        collect_hook_homes(path, &file.doc, &mut homes);
    }
    let callers = collect_hook_callers(tree, &homes);
    render_general_hooks(&homes, &callers, top, out);
    render_rows("Where state lives", STATE, &docs, out);
    render_state_heavy(tree, top, out);
    render_contexts(tree, &homes, &callers, top, out);
    render_rows("Feedback, dialogs and buttons", FEEDBACK, &docs, out);
    render_repeated_names(tree, top, out);
    render_rows("Styles in code", STYLES, &docs, out);
    render_rows(
        "Moments when state has to end or be checked again",
        MOMENTS,
        &docs,
        out,
    );
    render_sheets(tree, out);
}

// verus-boundary 18927b2348feecad94d308a2c9ab7d09d0c1a36a3706f43b8e5684c4a9545de9 mechanical: writes the section on what the tests hold on to, one pattern table over the test files.
pub fn render_tests(tree: &Tree, out: &mut String) {
    let docs: Vec<&Doc> = tree.tests.values().collect();
    line(out, "## 5. What the tests hold on to\n");
    render_rows("Patterns in test files", TEST_PATTERNS, &docs, out);
}
