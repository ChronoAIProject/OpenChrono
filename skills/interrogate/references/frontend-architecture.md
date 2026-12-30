# Review the architecture of a web or mobile front end

Apply this workflow alongside [interrogate](../SKILL.md) when the question is whether a front end (React, React Native, Vue, Svelte, Angular) is built soundly: the same UI defects keep coming back, state gets out of sync, pages behave inconsistently, or a rewrite or a library change is planned. For a single diff use [change review](change-review.md). The languages a front end may use are set in [Engineering guidelines](../../../guidelines/engineering-guidelines.md).

Judge an architecture by one thing: **how easy is it to write something wrong?** In a good one, the wrong version cannot be written, or fails at once in the compiler, a lint rule or a test. Which libraries it uses, how long the files are and how tidy the folders look matter only as far as they change that.

The result is a short report that a developer of that project can act on: what keeps going wrong and why, what to change first, and what is fine as it is.

## Ground rules

- **Read-only.** Change no code, install nothing into the project, post nothing. Copies and experiments go to a temporary directory.
- **A number is a lead, not a finding.** The scan counts text patterns. Something becomes a finding when you have read the code and can describe how it goes wrong for a user or a developer.
- **Say how you know.** Mark each statement as measured, reproduced, read in the code, or assumed. A plausible story that turns out false costs more than a gap you admit.
- **Look for what is right, too.** A review that finds everything bad gets ignored, and good parts are what the fix should copy.

## Steps

### 1. List everything that hurts, before going deep anywhere

```bash
openchrono frontend-scan <frontend-root> > <tmp>/scan.md     # --src DIR, --days 180, --top 12, --depth 1|2
```

`<frontend-root>` is the directory with the front end's `package.json`. The command reads tracked files and `git log`, starts no program except `git` and writes nothing. Check first that the directories and the number of files in the result make sense; if many imports are unresolved, the project uses aliases the scan does not know. If `openchrono` is missing, say so and collect the same counts by hand for the parts you rely on.

Start with the history section, not with the source. What needs fixing again and again shows where the structure is wrong far more reliably than reading does. Read the subjects of all fix commits and the messages, plus the relevant part of the diffs, of ten to twenty, **from different parts of the app**. Sort them into kinds of mistake. There are two shapes, and the second is easy to miss because no single file stands out:

- **One place is repaired again and again.** The owner of that state is unclear.
- **One mistake is repaired in different places,** for example every screen reacts to "app in the background" on its own. A shared answer is missing. Search for the places that still make it today; those are open bugs.

Write this list down with commits before you choose anything. The busiest feature draws all attention, and a report about that one feature is not a review of the architecture.

Two more sources, where they exist:

- **A sibling client** (web and mobile in one repository): compare how both solve the painful feature. A bug fixed on one side only is still open on the other.
- **Very large commits.** They hide single fixes, and some drop working code together with its tests. Do not read them; for a feature that had to be restored, `git log -S'<name>' -- <dir>` shows when it and its test disappeared. That is a cause outside the architecture, and belongs in the report as one.

### 2. Follow two of them to the end

Take one of each shape, if both exist. For each one, write down:

- the fact on the screen that was wrong (for example "is it stopping?")
- **every place that stores a part of that fact, and every place that writes it**, with file:line: component state, refs, stores, context, query cache, browser storage, URL, module variables
- every place that combines those parts again
- what happens when a request fails, when its answer is lost, on reload, and when the user has moved on

If several owners each hold a part and several components each combine the parts, they will disagree, and each fix repairs one combination.

### 3. Answer the eight questions

Check every question in the whole app, not only in the features of step 2. [The eight questions](#the-eight-questions) below say how to check each one, what is easily mistaken for a problem, and what a structural fix looks like.

1. How many places write the same state?
2. How many ways are there to do the same thing, retired ones included?
3. How much renders when one thing changes?
4. Which way do imports point?
5. Does anything enforce the written rules?
6. After a failure, can the code tell "refused" from "unknown"?
7. Do the tests hold on to behaviour or to implementation, and does CI run them?
8. Does state end when its reason ends (another account, sign-out, background, lost connection)?

A question may have the answer "fine", or "not relevant here". Both belong in the report.

### 4. Measure instead of guessing, where it decides something

If the app starts locally, measure rendering with the React profiler or a browser trace in a production build. If you recommend a library, a store or a compiler flag, try the hardest cases of this project in a small prototype first; the easy cases always work. If you cannot measure, say so and lower the claim.

### 5. Decide what to change

Make two lists, because they answer different questions.

**Fix now:** defects that can show a person somebody else's data, lose their work or do something twice, and that a small change closes. At most three. Look at them first, however small they are: a leak that a few lines close is more urgent than the best refactoring. Being easy is no reason to be on this list; doing damage is. If such a defect also has a structural cause, it stands here with its small fix, and the structure refers to it. If a document or a test demands the behaviour, call it a decision for the owner, not a defect.

**Change the structure:** rank by **how often it hurts × how many places it affects**, not by how ugly it is. For each of the top three, describe the target: who owns the fact, what the interface looks like (a few lines of code), and what gets deleted. If it is large, name the first step that can be merged alone, and what has to be in place before it, such as tests that CI does not run yet.

Then test every structural proposal, your own included. It is structural only if all three answers are yes:

1. Is the old code deleted in the same step?
2. Are there fewer writers, or fewer ways to do it, than before?
3. Can the same mistake no longer be written?

If not, call it a patch. A patch is right under "Fix now"; it must not be sold as the structural fix.

Typical patches in disguise: one more derived field that sums up five sources; a wrapper around the old hook; a rule in a document that nothing checks; moving files without changing who depends on whom.

### 6. Check your own draft

Go through the finished report once more and look up every count, every file:line, and every absolute statement ("no test covers this", "nobody clears it", "only here") in the code. Two or three of them are usually wrong, and one wrong statement costs the reader's trust in the rest.

## Report

Write in the user's language, for someone who knows front-end development but not this analysis. Short sentences, no invented terms. Lead with the answer.

```markdown
# <project>: is the architecture sound?
<Two or three sentences: sound or not, the main reason, what to do first.>

## Fix now
<Defects that leak, lose or repeat something: what a person sees, file:line, the small change, how
to reproduce it. Leave the section out if there are none.>

## What keeps breaking
<The kinds of mistake from step 1, each with commits, and the places that still make it today.>

## Eight questions
| Question | Result | Evidence |          <- one line each; "fine" is a valid result

## Change the structure
### 1. <the problem, as something a user or developer experiences>
What happens, with one real example (file:line, commit). Why it keeps happening. The target in a few
lines of code. What gets deleted. How to see that it worked.
### 2. … ### 3. …                          <- at most three; list the rest in one line each

## Other causes
<Outside the architecture, such as very large merges. Leave out if there are none.>

## Leave as it is
<Parts that look suspicious but are fine, and good parts worth copying.>

## Not checked
<What you could not run or did not read, and which statements depend on it.>
```

Keep it to about three pages; cut the table to a few words per cell first. Offer details or a migration plan afterwards instead of adding them.

## Mistakes to avoid

These all happened in real reviews:

- Beginning with a row of small, safe clean-ups, because they are easy to describe, while the core problem waits.
- The opposite: writing only about the busiest feature, while the same small mistake is open in ten other screens, or a leak that a few lines would close gets one sentence at the end.
- Adding a summary field over contradictory state. The sources remain, so the contradiction remains.
- Advising for or against a library from memory. A prototype later showed the opposite.
- Trusting counts: a pattern also matches comments, tests, generated code and names that only look alike.
- Judging tests by their number. A large suite can be red outside CI without anyone noticing; check which suites CI really runs.
- Planning a migration in which old and new ways live side by side with no date for deleting the old one.

## The eight questions

For each one: why it matters, how to check, what is often mistaken for a problem, and what a structural fix looks like.

### 1. How many places write the same state?

**Why:** two owners of one fact will disagree sooner or later. Most "the button shows the wrong state" bugs come from this.
**Check:** take a fact from the painful feature and search for its names (`isStopping`, `pending`, `status`). List writers, not readers. Look for: state copied from props or a query into `useState`; effects that keep two states in step; several booleans that exclude each other; the same storage key written in several files; refs that mirror state; a component's own "sending" next to a shared one.
**Not a problem:** many readers; local UI state such as "menu open"; a cache with one clear source.
**Fix:** one owner. Events go in, one state comes out, preferably one discriminated union instead of several flags. Everything else reports what happened and stores nothing.

### 2. How many ways are there to do the same thing?

**Why:** each way has its own idea of retries, errors, permissions and loading. Inconsistent behaviour on the screen is usually this, not carelessness.
**Check:** the scan lists ways to read data, own hooks with general names, buttons, dialogs, alerts and duplicated names. Open one example of each and compare what they do on an error, on a 401/403, on 429, while refreshing old data, and on unmount. The differences are the evidence, not the count. Look for retired implementations too: an old engine or page behind a feature flag, reachable only through old links, which every change of style or text still has to touch. In a repository with several clients, compare rules that both of them implement.
**Not a problem:** two tools for two different jobs (a query library for requests, a socket for live data); a shared component with variants.
**Fix:** one entry with the special parts declared per use, plus one component that displays its states. Migrate way by way and delete each old one completely. Before you recommend deleting a retired one, say what has to be checked first: flags set in production, old data that must stay readable. Rules that two clients share belong in one module without a UI framework.

### 3. How much renders when one thing changes?

**Why:** if frequently changing state sits high in the tree, everything below pays for it, and developers add memoisation everywhere to compensate.
**Check:** find the state that changes most often (streaming text, typing, dragging, timers, scroll position) and where it lives. In the scan: files with the most state, contexts with many readers. Look for a context value built anew on each render and for one hook that returns dozens of fields. Then measure: how many components render for one such change?
**Not a problem:** a re-render that costs a millisecond; missing `memo` in small trees. A compiler that memoises helps, but does not move state that sits in the wrong place.
**Fix:** move the state down, or into an object outside React that components subscribe to with a selector. Protect it with a test that counts renders.

### 4. Which way do imports point?

**Why:** if low layers import features, nothing can be understood, tested or moved alone.
**Check:** pairs of directories that import each other, cycles, and low-level directories (`utils`, `ui`, `api`, `store`) that import features. Open the most frequent offenders and ask why: is the thing in the wrong place, or does the caller need something passed in?
**Not a problem:** type-only imports; a top-level file that wires everything together; features that use a deliberate public entry of another feature.
**Fix:** write down the order of layers, enforce it with lint, and freeze today's violations in a list that can only get shorter. Shared rules move down, display without domain knowledge moves to the UI layer, and features offer one public entry file.

### 5. Does anything enforce the written rules?

**Why:** a rule that is only written down holds until the next deadline, or until the next contributor who copies the nearest example.
**Check:** collect the rules from `CLAUDE.md`, `AGENTS.md`, `CONTRIBUTING.md`, architecture documents and comments such as "do not use directly". For each: is there a type, a lint rule or a test? Does it run in CI, and does CI block on it? Count violations of two or three rules.
**Not a problem:** rules about judgement that no tool can check, if there are few.
**Fix, best first:** make the wrong thing impossible (types, not exporting it, removing the token); then a lint rule; then a test; a document only as a last resort.

### 6. After a failure, can the code tell "refused" from "unknown"?

**Why:** this is where users lose work or do something twice. When the connection breaks, the command may well have succeeded.
**Check:** pick two commands that matter (send, pay, create, delete). What happens on 4xx, on 5xx, on a lost connection, on reload during the request, on a double click? Is there an idempotency key, and does a retry reuse it? What does "Try again" send? Is `Retry-After` respected? Better than reading: run a test with a fake server that accepts the command and drops the answer.
**Not a problem:** retrying reads; commands that are harmless when repeated, such as "set to X".
**Fix:** an outcome type with accepted, refused and uncertain. After "uncertain" only a check or the same key is possible, never a new submission.

### 7. Do the tests hold on to behaviour or to implementation?

**Why:** tests tied to class names, mocks and internals break during a refactor without a real defect, and stay green with one. They then slow the change they should protect.
**Check:** how tests find elements, how many modules they mock, snapshots, fixed waits, skipped tests. Compare the test folders and configurations with those CI runs; whole folders are often left out, and tests that never run go out of date. Look for a hand-written substitute of the framework, and what it leaves out (timers, effects): bugs live exactly there.
**Not a problem:** unit tests of pure functions with internal names; a few test ids where nothing else identifies an element.
**Fix:** before a refactor, record today's behaviour of the affected feature in tests through the screen and the requests sent. Bring those suites into CI first.

### 8. Does state end when its reason ends?

**Why:** state that outlives its reason shows one person the data of another, or acts for a page nobody looks at. It is rarely noticed in testing, because testers seldom change accounts or leave the app.
**Check:** go through these moments and note, for each, who reacts and what is cleared:

- **Another account.** Is the user part of every cache key and storage key, or is everything cleared? Find every path: each call of the low-level sign-out, an expired session, and a change of account in a second tab, which reloads nothing here.
- **Background and foreground.** On mobile, "covered for a moment" (Control Center, Face ID, a permission dialog) is not "in the background". Count how many files listen on their own, and compare what they conclude.
- **Connection lost and back, reload, and another object opened** while an answer is on its way: does the late answer land in the wrong place?

**Not a problem:** public data in a shared cache; drafts kept on purpose, if they are bound to the account.
**Fix:** one place decides that the account changed, and starts everything below it afresh. One module answers "in front, covered, online, which account", and lint forbids listening directly. Adding the user to one more key is a patch: the next key will lack it.
