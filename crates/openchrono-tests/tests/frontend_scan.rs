//! Tests of `openchrono frontend-scan` (#147): the proved decisions at their boundaries, the
//! text scanners on small inputs, and the whole command on a front end built in a temporary
//! Git repository whose counts are known by construction.

use openchrono::frontend_history::{reads_like_fix, subject_words};
use openchrono::frontend_imports::{Import, cycles_of, imports_of, plain_json};
use openchrono::frontend_scan::{ScanMode, parse_scan_args, path_facts};
use openchrono::frontend_text::{Pat, count_row, prepare, strip_comments};
use openchrono::verified_frontend::{
    ImportFacts, PathFacts, PathKind, admit_scan_options, area_level, classify_path,
    decide_import_effect, is_dominant_directory, is_embedded_data, is_large_commit, is_state_heavy,
    occurs_repeatedly, shows_unimported_summary,
};
use openchrono_tests::openchrono_test_binary;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;
use tempfile::TempDir;

// ------------------------------------------------------------------ proved decisions

#[test]
fn scan_options_are_admitted_only_inside_their_limits() {
    assert!(admit_scan_options(1, 1, 0));
    assert!(admit_scan_options(3650, 100, 2));
    assert!(!admit_scan_options(0, 12, 0), "zero days");
    assert!(!admit_scan_options(3651, 12, 0), "more than ten years");
    assert!(!admit_scan_options(180, 0, 0), "zero rows");
    assert!(!admit_scan_options(180, 101, 0), "more than 100 rows");
    assert!(!admit_scan_options(180, 12, 3), "depth 3");
}

fn facts(skip: bool, code: bool, style: bool, test: bool, inside: bool) -> PathFacts {
    PathFacts {
        skip_marker: skip,
        code_extension: code,
        style_extension: style,
        test_marker: test,
        inside_source_root: inside,
    }
}

#[test]
fn a_path_is_classified_by_skip_then_test_then_position() {
    assert_eq!(
        classify_path(&facts(true, true, false, true, true)),
        PathKind::Skipped,
        "a skipped directory wins over everything"
    );
    assert_eq!(
        classify_path(&facts(false, true, false, true, false)),
        PathKind::Test,
        "a test counts even outside the source directory"
    );
    assert_eq!(
        classify_path(&facts(false, true, false, false, true)),
        PathKind::Source
    );
    assert_eq!(
        classify_path(&facts(false, true, false, false, false)),
        PathKind::Other,
        "code outside the source directory is not source"
    );
    assert_eq!(
        classify_path(&facts(false, false, true, false, true)),
        PathKind::Style
    );
    assert_eq!(
        classify_path(&facts(false, false, true, true, true)),
        PathKind::Style,
        "a test marker does not turn a style sheet into a test"
    );
    assert_eq!(
        classify_path(&facts(false, false, true, false, false)),
        PathKind::Other
    );
    assert_eq!(
        classify_path(&facts(false, false, false, false, true)),
        PathKind::Other
    );
}

#[test]
fn path_facts_read_markers_from_the_path_text() {
    let source = path_facts("src/features/cart/Cart.tsx", "src");
    assert!(source.code_extension && source.inside_source_root);
    assert!(!source.skip_marker && !source.test_marker && !source.style_extension);
    assert!(path_facts("src/features/cart/Cart.test.tsx", "src").test_marker);
    assert!(path_facts("e2e/cart.ts", "src").test_marker);
    assert!(!path_facts("e2e/cart.ts", "src").inside_source_root);
    assert!(path_facts("src/latest/Cart.tsx", "src").code_extension);
    assert!(
        !path_facts("src/latest/Cart.tsx", "src").test_marker,
        "`latest` contains `test` but is no test directory"
    );
    assert!(path_facts("node_modules/react/index.js", ".").skip_marker);
    assert!(path_facts("ios/Pods/x.js", ".").skip_marker);
    assert!(path_facts("src/api/types.d.ts", "src").skip_marker);
    assert!(path_facts("src/api/schema.gen.ts", "src").skip_marker);
    assert!(path_facts("src/app.css", "src").style_extension);
    assert!(
        !path_facts("srcs/app.ts", "src").inside_source_root,
        "`srcs` is not below `src`"
    );
    assert!(path_facts("anything/at/all.ts", ".").inside_source_root);
    assert!(!path_facts("src/Cart.TSX", "src").code_extension);
}

#[test]
fn embedded_data_starts_above_both_limits() {
    assert!(!is_embedded_data(600_000, 20_000));
    assert!(is_embedded_data(600_001, 10));
    assert!(is_embedded_data(100, 20_001));
}

#[test]
fn a_directory_is_dominant_above_three_tenths() {
    assert!(!is_dominant_directory(3, 10), "exactly 30% is not above");
    assert!(is_dominant_directory(31, 100));
    assert!(!is_dominant_directory(0, 0));
    assert!(is_dominant_directory(usize::MAX, usize::MAX));
}

#[test]
fn the_compared_level_follows_depth_container_and_dominance() {
    assert_eq!(area_level(0, 1, true, true), 0, "a file in the root");
    assert_eq!(area_level(2, 1, false, false), 0);
    assert_eq!(area_level(0, 3, false, false), 1);
    assert_eq!(area_level(0, 3, true, false), 2, "below a container");
    assert_eq!(
        area_level(0, 3, false, true),
        2,
        "below a dominant directory"
    );
    assert_eq!(
        area_level(0, 2, true, true),
        1,
        "no second directory to name"
    );
    assert_eq!(area_level(1, 3, true, true), 1, "--depth 1 wins");
    assert_eq!(area_level(2, 3, false, false), 2, "--depth 2 wins");
    assert_eq!(area_level(2, 2, false, false), 1);
}

fn import(
    resolved: bool,
    same_file: bool,
    type_only: bool,
    lazy: bool,
    same_area: bool,
) -> [bool; 4] {
    let effect = decide_import_effect(&ImportFacts {
        resolved,
        same_file,
        type_only,
        lazy,
        same_area,
    });
    [
        effect.reaches_target,
        effect.counts_type_only,
        effect.joins_file_graph,
        effect.counts_cross_directory,
    ]
}

#[test]
fn an_import_counts_by_kind_and_direction() {
    assert_eq!(import(false, false, false, false, false), [false; 4]);
    assert_eq!(
        import(true, true, false, false, true),
        [false; 4],
        "a file that names itself"
    );
    assert_eq!(
        import(true, false, false, false, false),
        [true, false, true, true],
        "an ordinary import of another directory"
    );
    assert_eq!(
        import(true, false, false, false, true),
        [true, false, true, false],
        "inside one directory it can still close a cycle"
    );
    assert_eq!(
        import(true, false, false, true, false),
        [true, false, false, true],
        "a lazy import counts but closes no cycle"
    );
    assert_eq!(
        import(true, false, true, false, false),
        [true, true, false, false],
        "types are counted apart"
    );
    assert_eq!(
        import(true, false, true, true, true),
        [true, false, false, false],
        "types inside one directory only reach the file"
    );
}

#[test]
fn thresholds_sit_where_the_report_says() {
    assert!(!is_large_commit(150));
    assert!(is_large_commit(151));
    assert!(!occurs_repeatedly(1));
    assert!(occurs_repeatedly(2));
    assert!(!is_state_heavy(2, 2, 1));
    assert!(is_state_heavy(2, 2, 2));
    assert!(is_state_heavy(usize::MAX, usize::MAX, usize::MAX));
    assert!(shows_unimported_summary(3, 10));
    assert!(!shows_unimported_summary(4, 10), "exactly 40% is not below");
    assert!(shows_unimported_summary(0, 1));
    assert!(!shows_unimported_summary(0, 0));
}

// ------------------------------------------------------------------ text scanners

fn doc(source: &str) -> openchrono::frontend_text::Doc {
    prepare(strip_comments(source))
}

fn found(source: &str) -> Vec<(String, bool, bool)> {
    imports_of(&doc(source))
        .into_iter()
        .map(
            |Import {
                 specifier,
                 type_only,
                 lazy,
             }| (specifier, type_only, lazy),
        )
        .collect()
}

fn one(specifier: &str, type_only: bool, lazy: bool) -> (String, bool, bool) {
    (specifier.to_owned(), type_only, lazy)
}

#[test]
fn comments_are_removed_but_addresses_are_kept() {
    assert_eq!(strip_comments("a /* b */ c"), "a  c");
    assert_eq!(strip_comments("a // b\nc"), "a \nc");
    assert_eq!(
        strip_comments("const u = 'https://example.invalid/x';"),
        "const u = 'https://example.invalid/x';"
    );
    assert_eq!(strip_comments("a /* never closed"), "a /* never closed");
    assert_eq!(
        strip_comments("a /*/ b"),
        "a /*/ b",
        "the star is not shared"
    );
    let globs = "'src/*', ".repeat(200_000);
    let started = std::time::Instant::now();
    assert_eq!(strip_comments(&globs), globs);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "many openings without a close are scanned once, took {:?}",
        started.elapsed()
    );
}

#[test]
fn imports_are_read_in_every_written_form() {
    assert_eq!(
        found("import React from 'react';\nimport { a,\n  b } from \"./ab\";\n"),
        vec![one("react", false, false), one("./ab", false, false)]
    );
    assert_eq!(
        found("import './side.css';\nexport * from './all';\nexport { x } from './x';"),
        vec![
            one("./side.css", false, false),
            one("./all", false, false),
            one("./x", false, false)
        ]
    );
    assert_eq!(
        found("const Page = lazy(() => import('./Page'));\nconst fs = require( \"fs\" );"),
        vec![one("./Page", false, true), one("fs", false, true)]
    );
    assert_eq!(
        found(
            "// import a from './commented';\n/* import b from './block'; */\nimport c from './c';"
        ),
        vec![one("./c", false, false)]
    );
}

#[test]
fn type_only_imports_are_told_apart() {
    assert_eq!(
        found("import type { A } from './a';"),
        vec![one("./a", true, false)]
    );
    assert_eq!(
        found("import { type A, type B } from './ab';"),
        vec![one("./ab", true, false)]
    );
    assert_eq!(
        found("import { type A, b } from './ab';"),
        vec![one("./ab", false, false)],
        "one value among the names"
    );
    assert_eq!(
        found("import Default, { type A } from './a';"),
        vec![one("./a", false, false)],
        "a default import is a value"
    );
    assert_eq!(
        found("export type { A } from './a';"),
        vec![one("./a", true, false)]
    );
    assert_eq!(
        found("import typeof X from './x';"),
        vec![one("./x", false, false)]
    );
}

#[test]
fn text_that_only_looks_like_an_import_is_left_out() {
    assert_eq!(found("const s = \"import x from 'y'\";"), vec![]);
    assert_eq!(found("reimport('./x'); obj.exports = 1;"), vec![]);
    assert_eq!(found("import('./' + name);"), vec![]);
    assert_eq!(found("import x from '';"), vec![]);
    assert_eq!(
        found("export const platform = 1;\nimport a from './a';"),
        vec![one("./a", false, false)],
        "a semicolon ends the search for `from`"
    );
    assert_eq!(
        found("a(); import b from './b'"),
        vec![one("./b", false, false)],
        "a statement may start after a semicolon"
    );
    assert_eq!(
        found("foo() import b from './b'"),
        vec![],
        "but not in the middle of a line"
    );
}

#[test]
fn many_exports_without_a_from_clause_are_scanned_once() {
    let mut source = String::new();
    for number in 0..40_000 {
        source.push_str(&format!(
            "export function f{number}() {{ return {number} }}\n"
        ));
    }
    source.push_str("const quote = 'x'\nimport last from './last'\n");
    let started = std::time::Instant::now();
    let imports = found(&source);
    assert_eq!(imports, vec![one("./last", false, false)]);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn configuration_json_with_comments_becomes_plain_json() {
    let text = r#"{
  // line comment
  "compilerOptions": {
    "paths": { "@/*": ["./src/*"], }, /* block */
    "strict": true,
  },
  "include": ["src/**/*.ts", "a // b", "c \" d"],
}"#;
    let value: serde_json::Value = serde_json::from_str(&plain_json(text)).expect("plain JSON");
    assert_eq!(value["compilerOptions"]["paths"]["@/*"][0], "./src/*");
    assert_eq!(value["include"][0], "src/**/*.ts");
    assert_eq!(value["include"][1], "a // b");
    assert_eq!(value["include"][2], "c \" d");
    assert_eq!(value["compilerOptions"]["strict"], true);
}

fn graph(edges: &[(&str, &str)]) -> BTreeMap<String, BTreeSet<String>> {
    let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (from, to) in edges {
        graph
            .entry((*from).to_owned())
            .or_default()
            .insert((*to).to_owned());
        graph.entry((*to).to_owned()).or_default();
    }
    graph
}

#[test]
fn cycles_are_the_groups_of_files_that_reach_each_other() {
    assert!(cycles_of(&graph(&[("a", "b"), ("b", "c"), ("a", "c")])).is_empty());
    assert!(
        cycles_of(&graph(&[("a", "a")])).is_empty(),
        "one file is no cycle"
    );
    let cycles = cycles_of(&graph(&[
        ("a", "b"),
        ("b", "a"),
        ("c", "d"),
        ("d", "e"),
        ("e", "c"),
        ("e", "a"),
        ("x", "c"),
    ]));
    assert_eq!(
        cycles,
        vec![
            vec!["c".to_owned(), "d".to_owned(), "e".to_owned()],
            vec!["a".to_owned(), "b".to_owned()]
        ]
    );
    let mut chain: Vec<(String, String)> = (0..50_000)
        .map(|number| (format!("n{number:05}"), format!("n{:05}", number + 1)))
        .collect();
    chain.push(("n50000".to_owned(), "n00000".to_owned()));
    let edges: Vec<(&str, &str)> = chain
        .iter()
        .map(|(from, to)| (from.as_str(), to.as_str()))
        .collect();
    let long = cycles_of(&graph(&edges));
    assert_eq!(long.len(), 1);
    assert_eq!(
        long[0].len(),
        50_001,
        "a long chain needs no deep recursion"
    );
}

#[test]
fn fix_commits_are_judged_by_whole_words_of_the_subject() {
    for subject in [
        "fix: total",
        "Fixes the total",
        "hotfix for login",
        "Revert \"feat: cart\"",
        "cart: regression in total",
        "修复购物车",
        "feat(cart): prevent a double charge",
    ] {
        assert!(reads_like_fix(subject), "{subject}");
    }
    for subject in [
        "feat: add a prefix to ids",
        "docs: fixture notes",
        "refactor: bugle call",
        "chore: racing stripes",
    ] {
        assert!(!reads_like_fix(subject), "{subject}");
    }
}

#[test]
fn subject_words_leave_out_the_prefix_and_the_stop_words() {
    let words: Vec<String> = subject_words("fix(cart): Total is stale after removing an item-row")
        .into_iter()
        .collect();
    assert_eq!(words, ["item-row", "removing", "stale", "total"]);
    let words: Vec<String> = subject_words("修复购物车总价显示 again")
        .into_iter()
        .collect();
    assert_eq!(
        words,
        ["修复购物", "车总价显"],
        "runs of four, a rest of one is dropped"
    );
    assert!(subject_words("fix: stop the stale poll").contains("stop"));
}

#[test]
fn a_row_counts_each_word_once_and_adds_text_alternatives() {
    let text =
        doc("useQuery({}); useQuery<Data>({}); x.useQuery; useQueryClient(); // useQuery(\n");
    assert_eq!(count_row(&text, &[Pat::Call("useQuery")]), 2);
    assert_eq!(
        count_row(
            &text,
            &[Pat::Call("useQuery"), Pat::CallStarting("useQuery")]
        ),
        3,
        "a word that matches two alternatives counts once"
    );
    assert_eq!(count_row(&text, &[Pat::Word("x"), Pat::Text("({})")]), 3);
    assert_eq!(
        count_row(
            &doc("Idempotency-Key idempotency"),
            &[Pat::TextNoCase("idempotency")]
        ),
        2
    );
}

// ------------------------------------------------------------------ the command

fn write(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("parent")).expect("create directory");
    fs::write(path, text).expect("write fixture file");
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("start git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn commit(repository: &Path, subject: &str) {
    git(repository, &["add", "-A"]);
    git(repository, &["commit", "-q", "-m", subject]);
}

const PACKAGE: &str = r#"{
  "name": "fixture-web",
  "scripts": { "dev": "vite", "test": "vitest run", "lint": "eslint ." },
  "dependencies": { "react": "^19.0.0", "@tanstack/react-query": "^5.0.0", "left-pad": "1.0.0" },
  "devDependencies": { "typescript": "^5.0.0", "vitest": "^3.0.0" }
}
"#;

const TSCONFIG: &str = r#"{
  // The alias below contains `/*`, and the include pattern contains `*/`.
  "compilerOptions": {
    "strict": true,
    "paths": { "@/*": ["./src/*"], },
  },
  "include": ["src/**/*.ts"],
}
"#;

const MAIN: &str = "import { App } from './app/App';\n\nexport const root = App;\n";

const APP: &str = r#"import { Cart } from '@/features/cart/Cart';
import { Profile } from '@/features/user/Profile';
import '../styles/app.css';

export const App = [Cart, Profile];
export const view = () => (
  <main className="cart" style={{ color: '#ff0000' }}>
    <button onClick={() => queryClient.clear()}>Try again</button>
    <ConfirmDialog onClose={() => signOut()} />
    {toast.error('failed')}
  </main>
);
"#;

const CART: &str = r#"import { session } from '../user/session';
import { api } from '@/shared/api';
import type { User } from '../user/types';
import { total } from './total';

const formatPrice = (price: number) => price;

export const Cart = (user: User) => {
  const [open, setOpen] = useState(false);
  const [count, setCount] = useState(0);
  const [note, setNote] = useState('');
  const box = useRef(null);
  const cart = useContext(CartContext);
  const query = useCartQuery();
  useEffect(() => setCount(1), []);
  useEffect(() => setOpen(true), []);
  return [session, api, total, user, open, count, note, setNote, box, cart, query, formatPrice];
};
"#;

const TOTAL_FIRST: &str = "export const total = (prices: number[]) => prices.length;\n";

const TOTAL_SECOND: &str =
    "export const total = (prices: number[]) => prices.reduce((sum, price) => sum + price, 0);\n";

const TOTAL_THIRD: &str = r#"// Recomputed on every change.
export const total = (prices: number[]) => prices.reduce((sum, price) => sum + price, 0);
export const CartContext = createContext(null);
export const saved = () => localStorage.getItem('cart');
"#;

const PROFILE: &str = r#"import { total } from '../cart/total';
import { api } from '@/shared/api';
import { session } from './session';
import { missing } from '@/shared/missing';

const Cart = () => import('../cart/Cart');

const formatPrice = (price: number) => price;

export const Profile = (userId: string) => {
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  const field = useRef(null);
  const cart = use(CartContext);
  const query = useCartQuery();
  const profile = useQuery({ queryKey: ['profile', userId], queryFn: api.profile });
  useEffect(() => setName('x'), []);
  useLayoutEffect(() => setBusy(false), []);
  return [total, api, session, missing, Cart, name, busy, field, cart, query, profile, formatPrice];
};
"#;

const SESSION_FIRST: &str = "import { Profile } from './Profile';\nimport { type User } from './types';\n\nexport const session = (user: User) => [Profile, user];\n";

const SESSION_SECOND: &str = "import { Profile } from './Profile';\nimport { type User } from './types';\n\nexport const session = (user: User) => [Profile, user, Date.now()];\n";

const TYPES: &str = "export type User = { name: string };\n";

const API_FIRST: &str = r#"export const api = { base: '/api' };
export const load = () => fetch('/api/cart');
export const save = (body: string) => fetch('/api/cart', { method: 'POST', body });
export const useCartQuery = () => useQuery({ queryKey: ['cart'], queryFn: load });
"#;

const API_SECOND: &str = r#"export const api = { base: '/api/v2' };
export const load = () => fetch('/api/cart');
export const save = (body: string) => fetch('/api/cart', { method: 'POST', body });
export const useCartQuery = () => useQuery({ queryKey: ['cart'], queryFn: load });
"#;

const UNUSED: &str = "// eslint-disable-next-line no-console\nexport const unused: any = 1;\n// @ts-ignore\nexport const other = unused as any;\nexport const list: Array<any> = [];\nexport const company = 1;\n";

const CART_TEST: &str = "import { Cart } from './Cart';\n\nvi.mock('./total');\n\nit.skip('shows the total', () => {\n  screen.getByRole('button');\n  screen.getByTestId('total');\n});\n\nexport const check = Cart;\n";

const SESSION_TEST: &str =
    "it('keeps the session', () => {\n  screen.getByText('signed in');\n});\n";

const CART_SPEC: &str = "test('cart', async ({ page }) => {\n  await page.getByRole('button').click();\n  await page.waitForTimeout(500);\n});\n";

const LINT_CONFIG: &str = "export default [\n  { rules: { 'no-restricted-imports': 'error', 'boundaries/element-types': 'error', 'react-hooks/exhaustive-deps': 'warn' } },\n];\n";

const WEB_WORKFLOW: &str = "name: web\non: [push]\njobs:\n  check:\n    runs-on: ubuntu-latest\n    steps:\n      - name: Run npm test\n        run: npm test --prefix web\n      - run: npx playwright test --config web/playwright.config.ts\n";

const API_WORKFLOW: &str = "name: api\non: [push]\njobs:\n  check:\n    runs-on: ubuntu-latest\n    steps:\n      - run: npm run lint --prefix api\n";

const STYLE: &str = r#".cart { color: #ff0000 !important; }
"#;

/// A repository with a front end in `web/` and a sibling `api/`, built by six commits.
struct Fixture {
    _directory: TempDir,
    repository: PathBuf,
    web: PathBuf,
    report: String,
}

fn run_scan_in(directory: &Path, args: &[&str]) -> Output {
    Command::new(openchrono_test_binary())
        .arg("frontend-scan")
        .args(args)
        .current_dir(directory)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("start openchrono")
}

fn stdout_of(output: &Output) -> String {
    assert!(
        output.status.success(),
        "exit {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).expect("the report is UTF-8")
}

fn build_fixture() -> Fixture {
    let directory = tempfile::tempdir().expect("temporary directory");
    let repository = fs::canonicalize(directory.path())
        .expect("canonical path")
        .join("repository");
    let web = repository.join("web");
    fs::create_dir_all(&web).expect("create web");
    git(&repository, &["init", "-q", "-b", "main"]);

    write(&web, "package.json", PACKAGE);
    write(&web, "tsconfig.json", TSCONFIG);
    write(&web, "src/main.tsx", MAIN);
    write(&web, "src/app/App.tsx", APP);
    write(&web, "src/features/cart/Cart.tsx", CART);
    write(&web, "src/features/cart/Cart.test.tsx", CART_TEST);
    write(&web, "src/features/cart/total.ts", TOTAL_FIRST);
    write(&web, "src/features/user/Profile.tsx", PROFILE);
    write(&web, "src/features/user/session.ts", SESSION_FIRST);
    write(&web, "src/features/user/types.ts", TYPES);
    write(&web, "src/shared/api.ts", API_FIRST);
    write(&web, "src/shared/unused.ts", UNUSED);
    write(&web, "src/styles/app.css", STYLE);
    write(
        &web,
        "src/features/cart/Cart.module.css",
        ".row { color: rgb(0, 0, 0); }\n",
    );
    write(
        &web,
        "src/data/big.ts",
        &format!("export const big = '{}';\n", "x".repeat(20_001)),
    );
    write(
        &web,
        "node_modules/left-pad/index.js",
        "module.exports = 1;\n",
    );
    write(&repository, "api/server.ts", "export const server = 1;\n");
    write(&repository, ".gitignore", "node_modules/\n");
    write(
        &repository,
        "CLAUDE.md",
        "# Rules\n\nFeatures import shared code, never each other.\n",
    );
    write(&web, "CONTRIBUTING.md", "# Layers\n");
    write(&web, "eslint.config.js", LINT_CONFIG);
    write(
        &web,
        "vitest.config.ts",
        "export default { test: { include: ['src/**/*.test.tsx'] } };\n",
    );
    write(
        &web,
        "playwright.config.ts",
        "export default { testDir: 'e2e' };\n",
    );
    write(&web, "e2e/cart.spec.ts", CART_SPEC);
    write(
        &web,
        "src/features/user/__tests__/session.test.ts",
        SESSION_TEST,
    );
    write(&repository, ".github/workflows/web.yml", WEB_WORKFLOW);
    write(&repository, ".github/workflows/api.yml", API_WORKFLOW);
    commit(&repository, "feat: add the cart");

    write(&web, "src/features/cart/total.ts", TOTAL_SECOND);
    commit(
        &repository,
        "fix(cart): total is stale after removing an item",
    );

    write(&web, "src/features/cart/total.ts", TOTAL_THIRD);
    write(&web, "src/features/cart/Cart.tsx", &format!("{CART}\n"));
    write(&repository, "api/server.ts", "export const server = 2;\n");
    commit(&repository, "fix(cart): stale total flickers on reload");

    write(&web, "src/features/user/session.ts", SESSION_SECOND);
    commit(&repository, "fix: profile shows a stale session");

    write(&repository, "README.md", "# Fixture\n");
    commit(&repository, "docs: fix the readme");

    write(&web, "src/shared/api.ts", API_SECOND);
    for number in 0..151 {
        write(
            &repository,
            &format!("api/bulk/f{number:03}.ts"),
            &format!("export const f{number} = {number};\n"),
        );
    }
    commit(&repository, "chore: import the client");

    let report = stdout_of(&run_scan_in(&repository, &["web"]));
    Fixture {
        _directory: directory,
        repository,
        web,
        report,
    }
}

fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(build_fixture)
}

fn section<'a>(report: &'a str, heading: &str) -> &'a str {
    let start = report
        .find(heading)
        .unwrap_or_else(|| panic!("no heading {heading:?} in:\n{report}"));
    let rest = &report[start..];
    let end = rest[heading.len()..]
        .find("\n## ")
        .map_or(rest.len(), |offset| heading.len() + offset);
    &rest[..end]
}

#[track_caller]
fn has_line(text: &str, wanted: &str) {
    assert!(
        text.lines().any(|line| line == wanted),
        "no line {wanted:?} in:\n{text}"
    );
}

fn snapshot(directory: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in fs::read_dir(&current).expect("read directory") {
            let path = entry.expect("directory entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let name = path
                    .strip_prefix(directory)
                    .expect("below the directory")
                    .to_string_lossy()
                    .into_owned();
                files.insert(name, fs::read(&path).expect("read file"));
            }
        }
    }
    files
}

#[test]
fn the_overview_counts_source_tests_styles_and_names_the_stack() {
    let report = &fixture().report;
    let lines: usize = [
        MAIN,
        APP,
        &format!("{CART}\n"),
        TOTAL_THIRD,
        PROFILE,
        SESSION_SECOND,
        TYPES,
        API_SECOND,
        UNUSED,
    ]
    .iter()
    .map(|text| text.matches('\n').count())
    .sum();
    assert!(report.starts_with("# Scan of web (src)\n\n"), "{report}");
    has_line(
        report,
        &format!("- Source: 9 files, {lines} lines. Tests: 3 files. Style sheets: 2 files."),
    );
    has_line(report, "- Left out as embedded data: `src/data/big.ts`");
    has_line(
        report,
        "- Stack: @tanstack/react-query ^5.0.0, react ^19.0.0, typescript ^5.0.0, vitest ^3.0.0",
    );
}

#[test]
fn the_history_counts_fix_commits_by_word_directory_and_file() {
    let history = section(&fixture().report, "## 1. History");
    has_line(
        history,
        "## 1. History: what keeps breaking (last 180 days)",
    );
    has_line(
        history,
        "5 commits, 3 of them read like fixes (judged by the subject line).",
    );
    has_line(
        history,
        "| stale | 3 | 2 | fix: profile shows a stale session |",
    );
    has_line(
        history,
        "| total | 2 | 1 | fix(cart): stale total flickers on reload |",
    );
    assert!(
        !history.contains("| flickers |") && !history.contains("| readme |"),
        "a word of one commit and a commit outside the source directory:\n{history}"
    );
    has_line(history, "| features/cart | 2 | 3 |");
    has_line(history, "| features/user | 1 | 2 |");
    has_line(history, "| src/features/cart/total.ts | 2 |");
    has_line(history, "| src/features/cart/Cart.tsx | 1 |");
    has_line(history, "| src/features/user/session.ts | 1 |");
    has_line(
        history,
        "1 fix commits also changed code outside this app. A sibling client there may hold the same rules twice; look for fixes that only one side got.",
    );
    has_line(history, "| api | 1 |");
    has_line(
        history,
        "1 commits change more than 150 code files. They hide single fixes and can drop working code together with its tests:",
    );
    assert!(
        history
            .lines()
            .any(|line| line.ends_with(" chore: import the client | 152 |")),
        "{history}"
    );
}

#[test]
fn the_imports_section_counts_directions_types_cycles_and_unused_files() {
    let imports = section(&fixture().report, "## 2. Imports");
    has_line(
        imports,
        "- 8 imports cross a directory, 1 more import only types.",
    );
    has_line(
        imports,
        "- 1 pairs of directories import each other. 1 groups of files form a cycle; the largest has 2 files.",
    );
    has_line(
        imports,
        "- 1 local imports could not be resolved, for example `@/shared/missing`. If this is a large share, the numbers here are too low.",
    );
    has_line(imports, "| features/cart | features/user | 1 | 2 |");
    has_line(imports, "| features/user | 3 | 2 | 3 |");
    has_line(imports, "| features/cart | 2 | 3 | 2 |");
    has_line(imports, "| shared | 2 | 2 | 0 |");
    has_line(imports, "| app | 1 | 1 | 2 |");
    has_line(imports, "| (root) | 1 | 0 | 1 |");
    has_line(
        imports,
        "| src/features/cart/Cart.tsx | 2 | app, features/user |",
    );
    has_line(
        imports,
        "| src/shared/api.ts | 2 | features/cart, features/user |",
    );
    has_line(
        imports,
        "Largest file cycle: `src/features/user/Profile.tsx`, `src/features/user/session.ts`",
    );
    has_line(
        imports,
        "- 1 files are imported by no other source file (unused, an entry, or found by a file-based router), for example `src/shared/unused.ts`.",
    );
}

#[test]
fn the_rules_section_names_documents_lint_rules_ci_steps_and_unnamed_test_configs() {
    let rules = section(&fixture().report, "## 4. Rules");
    has_line(
        rules,
        "- Written rules to compare with the code: `CLAUDE.md`, `web/CONTRIBUTING.md`",
    );
    has_line(
        rules,
        "- Lint config: `web/eslint.config.js`. Rules about imports: boundaries/element-types, exhaustive-deps, no-restricted-imports",
    );
    has_line(
        rules,
        "- Type checking: `strict` on. In source: 3 `any`, 1 ts-ignore/expect-error, 1 lint-disable comments.",
    );
    has_line(rules, "- Scripts: `test`, `lint`");
    has_line(
        rules,
        "Checks in CI workflows that mention this app (2; other CI systems are not read):",
    );
    has_line(rules, "- `npm test --prefix web` (web.yml)");
    has_line(
        rules,
        "- `npx playwright test --config web/playwright.config.ts` (web.yml)",
    );
    assert!(
        !rules.contains("--prefix api"),
        "a workflow that does not mention the app is left out:\n{rules}"
    );
    has_line(
        rules,
        "- Test configurations: 2. Named nowhere in the repository: `vitest.config.ts`. A default name such as `jest.config.js` is found without being named. A config that is named may still not run in CI, so compare the folders below with the workflows.",
    );
    has_line(rules, "| beside the source | 1 |");
    has_line(rules, "| e2e | 1 |");
    has_line(rules, "| src/features/user/__tests__ | 1 |");
}

#[test]
fn the_variants_section_counts_the_ways_data_state_and_feedback_are_handled() {
    let variants = section(&fixture().report, "## 3. How many ways");
    has_line(variants, "| useQuery | 2 | 2 |");
    has_line(variants, "| fetch() | 2 | 1 |");
    has_line(
        variants,
        "- Query keys written in place: 2 different first parts, 1 of them never together with a user or account: `cart`. Harmless only if a change of account clears the whole cache.",
    );
    has_line(
        variants,
        "- Files that send POST: 1; 1 of them name no request id or idempotency key, for example `src/shared/api.ts`. Look first at those that send, create or pay, and check whether a shared function adds the id for them.",
    );
    has_line(variants, "| useCartQuery | 2 | src/shared/api.ts |");
    has_line(variants, "| useState | 5 | 2 |");
    has_line(variants, "| useRef | 2 | 2 |");
    has_line(variants, "| useEffect / useLayoutEffect | 4 | 2 |");
    has_line(variants, "| createContext | 1 | 1 |");
    has_line(variants, "| localStorage | 1 | 1 |");
    let cart_lines = CART.matches('\n').count() + 1;
    has_line(
        variants,
        &format!("| src/features/cart/Cart.tsx | 3 | 2 | 1 | {cart_lines} |"),
    );
    assert!(
        !variants.contains("| src/features/user/Profile.tsx | 2 | 2 | 1 |"),
        "five hooks of state are not above five:\n{variants}"
    );
    has_line(variants, "| CartContext | 2 | src/features/cart/total.ts |");
    has_line(variants, "| <button> written directly | 1 | 1 |");
    has_line(variants, "| Modal / Dialog / Sheet components | 1 | 1 |");
    has_line(variants, "| toast calls | 1 | 1 |");
    has_line(variants, "| retry wording | 1 | 1 |");
    has_line(
        variants,
        "The same name defined at the top level of several files, exported or not (1 names; `Props` and the like mean nothing):",
    );
    has_line(
        variants,
        "| formatPrice | 2 | src/features/cart/Cart.tsx, src/features/user/Profile.tsx |",
    );
    has_line(variants, "| class strings | 1 | 1 |");
    has_line(variants, "| inline style | 1 | 1 |");
    has_line(variants, "| colour literals | 1 | 1 |");
    has_line(variants, "| clear() of a cache, store or map | 1 | 1 |");
    has_line(variants, "| sign-out calls | 1 | 1 |");
    has_line(
        variants,
        "- 1 global sheets (1 lines), 1 CSS Modules, 2 colour literals, 1 `!important`.",
    );
    assert!(
        !variants.contains("| useMutation |") && !variants.contains("| sessionStorage |"),
        "a pattern without a use has no row:\n{variants}"
    );
}

#[test]
fn the_tests_section_counts_how_tests_find_and_fake_things() {
    let tests = section(&fixture().report, "## 5. What the tests hold on to");
    has_line(tests, "### Patterns in test files");
    has_line(tests, "| by role, label or text | 3 | 3 |");
    has_line(tests, "| by test id | 1 | 1 |");
    has_line(tests, "| module mocks | 1 | 1 |");
    has_line(tests, "| skipped | 1 | 1 |");
    has_line(tests, "| fixed waits | 1 | 1 |");
    assert!(!tests.contains("| snapshots |"), "{tests}");
}

#[test]
fn depth_one_compares_first_level_directories() {
    let fixture = fixture();
    let report = stdout_of(&run_scan_in(&fixture.repository, &["web", "--depth", "1"]));
    let imports = section(&report, "## 2. Imports");
    has_line(
        imports,
        "- 5 imports cross a directory, 0 more import only types.",
    );
    has_line(imports, "| features | 5 | 2 | 2 |");
}

#[test]
fn the_scan_changes_nothing_and_needs_only_git() {
    let fixture = fixture();
    let before = snapshot(&fixture.repository);
    let again = stdout_of(&run_scan_in(&fixture.repository, &["web"]));
    assert_eq!(again, fixture.report, "two runs print the same report");
    let elsewhere = tempfile::tempdir().expect("temporary directory");
    let absolute = fixture.web.to_string_lossy().into_owned();
    assert_eq!(
        stdout_of(&run_scan_in(elsewhere.path(), &[&absolute])),
        fixture.report,
        "the working directory does not matter"
    );

    let programs = tempfile::tempdir().expect("temporary directory");
    let real_git = PathBuf::from(git(&fixture.repository, &["--exec-path"])).join("git");
    assert!(real_git.is_file(), "{}", real_git.display());
    std::os::unix::fs::symlink(&real_git, programs.path().join("git")).expect("link git");
    let only_git = Command::new(openchrono_test_binary())
        .args(["frontend-scan", "web"])
        .current_dir(&fixture.repository)
        .env_clear()
        .env("PATH", programs.path())
        .env("HOME", programs.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("start openchrono");
    assert_eq!(
        stdout_of(&only_git),
        fixture.report,
        "with nothing but git to start, the report is the same"
    );
    assert_eq!(
        snapshot(&fixture.repository),
        before,
        "no file of the repository, its Git directory included, was changed"
    );
    assert!(git(&fixture.repository, &["status", "--porcelain"]).is_empty());
}

#[test]
fn a_directory_without_git_is_read_from_disk_and_says_so() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let root = fs::canonicalize(directory.path()).expect("canonical path");
    write(&root, "package.json", "{}\n");
    write(
        &root,
        "app/main.ts",
        "import { a } from './a';\nexport const main = a;\n",
    );
    write(&root, "app/a.ts", "export const a = 1;\n");
    write(&root, "node_modules/x/index.js", "module.exports = 1;\n");
    let empty = tempfile::tempdir().expect("temporary directory");
    let output = Command::new(openchrono_test_binary())
        .arg("frontend-scan")
        .arg(&root)
        .current_dir(&root)
        .env("PATH", empty.path())
        .output()
        .expect("start openchrono");
    let report = stdout_of(&output);
    has_line(
        &report,
        "- Source: 2 files, 3 lines. Tests: 0 files. Style sheets: 0 files.",
    );
    has_line(&report, "- Stack: no package.json read");
    has_line(&report, "**No Git history could be read here.**");
    has_line(
        &report,
        "0 commits, 0 of them read like fixes (judged by the subject line).",
    );
    assert!(report.starts_with(&format!(
        "# Scan of {} (.)\n",
        root.file_name().expect("name").to_string_lossy()
    )));
}

const EVERY_PATTERN: &str = r##"import React, { type Node } from 'react';
export * from "./all";
const Page = lazy(() => import('./Page'));
const data = useQuery<Data>({ queryKey: ['cart', userId], queryFn: load });
useInfiniteQuery(); useSuspenseQuery(); useMutation(); useSWRInfinite(); axios.get(url);
fetch('/x', { method: 'POST' }); client.post<Reply>('/y'); new WebSocket(url); setInterval(tick, 1000);
const backoff = retryDelay; headers['Idempotency-Key'] = requestId; queryClient.setQueryData(key, value);
export function useCartQuery() { return useReducer(reduce, 0); }
const store = create<State>()(persist(set => ({}))); const flag = atom(0); useSyncExternalStore(sub, get);
sessionStorage.x; AsyncStorage.getItem('k'); window.dispatchEvent(new CustomEvent('x'));
history.pushState({}, ''); location.href = '/login';
export const ThemeContext: Ctx = React.createContext(null); const theme = useContext(ThemeContext);
<button role="alert" className={styles.row} style={{ color: "#fff" }}>重试</button>
<dialog role="alertdialog"><ConfirmModal /><ErrorBanner /><Spinner /></dialog> toast('saved'); 'try again';
const Box = styled.div`color: rgba(0, 0, 0, 0.5);`; StyleSheet.create({}); <p class="w-[12px] bg-[#abcdef]" />
cache.clear(); queryClient.removeQueries(); logout(); sign_out_everywhere(); AppState.addEventListener('change', f);
window.addEventListener('focus', f); window.addEventListener("offline", f); navigator.onLine; NetInfo.fetch();
new BroadcastChannel('x'); addEventListener('storage', f); onbeforeunload = f; useBlocker(); useFeatureFlag('a');
screen.getByRole('button'); getAllByText('x'); findByTestId('y'); container.querySelector('.row'); expect(x).toHaveClass('a');
vi.mock('./api'); jest.mock('./api'); import { render } from './test-harness'; vi.useFakeTimers(); expect(x).toMatchSnapshot();
it.skip('a', f); xdescribe('b', f); await page.waitForTimeout(500); setTimeout(done, 1500);
// eslint-disable-next-line
const loose: any = value as any; // @ts-ignore
/* a block comment */ const url = 'https://example.invalid/a//b';
"##;

#[test]
fn text_cut_anywhere_or_mixed_with_other_scripts_is_scanned_without_failing() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let root = fs::canonicalize(directory.path()).expect("canonical path");
    write(
        &root,
        "package.json",
        "{ \"scripts\": { \"test\": \"vitest\" } }\n",
    );
    write(
        &root,
        "tsconfig.json",
        "{ \"compilerOptions\": { \"paths\": { \"@/*\": [\"./src/*\"] } } }\n",
    );
    let mut files = 0usize;
    for (at, _) in EVERY_PATTERN.char_indices() {
        let (before, after) = EVERY_PATTERN.split_at(at);
        write(&root, &format!("src/cut/c{at}.tsx"), before);
        write(
            &root,
            &format!("src/wide/w{at}.tsx"),
            &format!("{before}é漢{after}"),
        );
        write(&root, &format!("src/tail/t{at}.test.tsx"), after);
        files += 3;
    }
    let empty = tempfile::tempdir().expect("temporary directory");
    let output = Command::new(openchrono_test_binary())
        .arg("frontend-scan")
        .arg(&root)
        .current_dir(&root)
        .env("PATH", empty.path())
        .output()
        .expect("start openchrono");
    let report = stdout_of(&output);
    assert!(files > 6_000, "{files}");
    for heading in ["## 1. ", "## 2. ", "## 3. ", "## 4. ", "## 5. "] {
        assert!(report.contains(heading), "no {heading} in the report");
    }
    assert!(report.contains("| useQuery |"), "{report}");
    assert!(report.contains("| by role, label or text |"), "{report}");
}

#[track_caller]
fn stops_with(output: &Output, message: &str) {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "nothing on standard output");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(message), "{stderr}");
}

#[test]
fn wrong_arguments_and_wrong_directories_stop_with_exit_2() {
    let fixture = fixture();
    let here = &fixture.repository;
    stops_with(&run_scan_in(here, &[]), "Pass the directory");
    stops_with(
        &run_scan_in(here, &["web", "api"]),
        "Pass one frontend root",
    );
    stops_with(
        &run_scan_in(here, &["web", "--fast"]),
        "Unknown option --fast",
    );
    stops_with(
        &run_scan_in(here, &["web", "--days"]),
        "--days needs a value",
    );
    stops_with(&run_scan_in(here, &["web", "--days", "x"]), "whole number");
    stops_with(
        &run_scan_in(here, &["web", "--days", "0"]),
        "--days 1 to 3650",
    );
    stops_with(
        &run_scan_in(here, &["web", "--top", "101"]),
        "--top 1 to 100",
    );
    stops_with(
        &run_scan_in(here, &["web", "--depth", "3"]),
        "--depth needs 1 or 2",
    );
    stops_with(&run_scan_in(here, &["missing"]), "Not a directory: missing");
    stops_with(
        &run_scan_in(here, &["web/package.json"]),
        "Not a directory: web/package.json",
    );
    stops_with(
        &run_scan_in(here, &["web", "--src", "docs"]),
        "No source files found below",
    );
    let usage = String::from_utf8_lossy(&run_scan_in(here, &["web", "--fast"]).stderr).into_owned();
    assert!(
        usage.contains("Usage: openchrono frontend-scan <frontend-root>"),
        "{usage}"
    );

    let help = run_scan_in(here, &["--help"]);
    assert!(stdout_of(&help).starts_with("Usage: openchrono frontend-scan <frontend-root>"));
}

#[test]
fn arguments_are_parsed_into_options() {
    let args: Vec<String> = [
        "web/", "--src", "/app/", "--days", "30", "--top", "5", "--depth", "2",
    ]
    .iter()
    .map(|text| (*text).to_owned())
    .collect();
    let Ok(ScanMode::Scan(options)) = parse_scan_args(&args) else {
        panic!("the arguments are valid");
    };
    assert_eq!(options.root, PathBuf::from("web/"));
    assert_eq!(options.src.as_deref(), Some("app"));
    assert_eq!((options.days, options.top, options.depth), (30, 5, 2));
    let Ok(ScanMode::Scan(defaults)) = parse_scan_args(&["web".to_owned()]) else {
        panic!("one root is enough");
    };
    assert_eq!(defaults.src, None);
    assert_eq!((defaults.days, defaults.top, defaults.depth), (180, 12, 0));
    assert_eq!(parse_scan_args(&["-h".to_owned()]), Ok(ScanMode::Help));
    assert!(parse_scan_args(&["web".to_owned(), "--src".to_owned(), "/".to_owned()]).is_err());
}
