# Lefthook + vendored estate guards — DRAFT

Status: **implemented 2026-12-31** (Option B; commit `4db0bbc`). The
approval discussion is preserved below the implementation record.
Model: `remusa/izuru` (GitHub, vendored 2026-12-31 from `rms/estate-guards`
v1). Decision needed on scope (see "The workflow decision") before
implementation starts.

**Update later the same day:** izuru itself relaxed the guards
(`872b685a8 fix(hooks): relax guards for solo direct-to-master flow`) —
dropped `check-no-commit-on-master.sh` and
`check-no-direct-master-push.sh`, kept `check-push-linear.sh` +
conventional-commit, with the header now stating solo direct-to-master
is deliberate there. That is exactly Option B below: vendoring izuru's
*current* tree needs no divergence note at all, just the same relaxed
header with sudare's name in it. Recommendation strengthened to B.

## Why

Sudare today has **no repo-local git hooks at all**:

- No `lefthook.yml`, no `.lefthook/`, no `scripts/` hook directory.
- The only enforcement surface is vulcan's global dispatcher shim
  (`~/.config/git/hooks/*`, `core.hooksPath`), which forwards to
  `.git/hooks/<name>` *if present* — and nothing is ever present, so on
  this host the guards silently no-op. On any other clone (a fresh
  checkout anywhere) there is no shim and no hooks, full stop.

What that means in practice: nothing stops a malformed commit subject, a
merge commit landing on `master` (e.g. a web-UI merge of some future PR),
or a fat-fingered `git push origin master` of the wrong thing. Izuru hit
the same shape of problem and solved it by **vendoring** the estate
guards into the repo — the forgejo originals (`rms/estate-guards`) are
private, and a public GitHub repo's clones cannot fetch them, so the
scripts must live in-tree to run at all.

## What izuru has (the template)

`lefthook.yml` + `.lefthook/<hook>/<script>` (lefthook's `script:` layout),
four jobs, scripts vendored verbatim with a version header in
`lefthook.yml` ("Estate guards vendored from rms/estate-guards v1
(2026-12-31)… update by re-copying from estate-guards and bumping the
version note"):

| Hook | Job | Script | Rule |
|------|-----|--------|------|
| pre-commit | no-commit-on-master | `check-no-commit-on-master.sh` | Refuse commits whose HEAD is `master` (`MASTER_COMMIT_ALLOW="<reason>"` hatch) |
| pre-push | no-direct-master-push | `check-no-direct-master-push.sh` | Refuse direct pushes to `master` (`Allow-Direct-Master:` trailer hatch; also refuses deleting master) |
| pre-push | no-merge-to-master | `check-push-linear.sh` | Refuse new merge commits on `refs/heads/master` (`Allow-Merge-Commit:` hatch) |
| commit-msg | conventional-commit | `commit-msg` | Subject must be conventional (`type[(scope)][!]: …`, ≤100 chars); POSIX-sh shim, no toolchain needed |

Install (izuru README): `lefthook install` after clone. That writes the
shims into `.git/hooks/`; on estate hosts the global dispatcher shim
forwards to them, elsewhere they run directly.

Each bash guard carries a `--self-test` (decide-function cases) — izuru
kept them, and the self-tests run from the vendored copy.

## The workflow decision (the one real question)

Two of the four guards encode **PR-only master**: refuse commits on
master, refuse direct pushes to master. Izuru's workflow is PR-based, so
they fit. **Sudare's is not**: every change in this repo's history —
including all agent work — is committed and pushed directly to `master`,
with release tags cut from it. There are no PRs and no branch protection
on the GitHub side.

Options:

- **A. Verbatim (all four guards).** Adopts PR-only master wholesale:
  branch + PR + rebase-merge for everything, including release bumps.
  *Cons:* breaks the current direct-commit flow on day one (every commit
  needs `MASTER_COMMIT_ALLOW` or a branch detour); the scripts' refusal
  messages contain a forgejo/sops copy-paste recipe that is wrong for a
  GitHub repo; release tagging workflow fights the guards. *Pros:* full
  estate consistency, no drift from izuru.
- **B. Subset (recommended): `conventional-commit` + `check-push-linear`
  only.** Both rules are already true of every commit this repo has ever
  taken (conventional subjects, linear direct pushes), so adoption is
  zero-friction today, and the guards catch the actual accident shapes:
  a merge commit arriving via GitHub's web UI, a sloppy subject. The two
  PR-only guards are omitted *deliberately* and the omission + reason is
  stated in the `lefthook.yml` header ("sudare's master is the release
  ref; direct pushes are the workflow — if that ever changes, add the
  other two jobs from estate-guards v1"). *Cons:* sudare diverges from
  izuru's job list; one more thing to revisit if the workflow changes.
- **C. Subset + no-commit-on-master with a standing escape hatch.**
  A's friction without A's consistency. Not recommended.

**Recommendation: B.** Vendoring is about accidents, not workflow
conversion; B gets the accident protection at zero workflow cost, and
the header note makes the divergence explicit and reversible. If sudare
ever moves to PRs, A is a two-job addition to `lefthook.yml` (scripts
already vendored… only if we vendor all four now — see below).
Postscript: izuru landed on B the same evening (see Update at top), so
B is now "copy izuru HEAD", not a sudare-only deviation.

Sub-decision if B: vendor **two** scripts (subset-clean) or all **four**
(ready for A later, but two dead scripts in-tree invite "why is this
here" and their messages describe a workflow we don't have). Draft
proposes **two** — vendoring is a copy operation; adding the other two
later is the same copy.

## Implementation sketch (after approval)

1. **Vendor** from `remusa/izuru` `.lefthook/` (byte-identical source
   available on GitHub; homelab's `scripts/check-*.sh` are the same
   originals — copy from izuru so the provenance note matches):
   - `.lefthook/commit-msg/commit-msg`
   - `.lefthook/pre-push/check-push-linear.sh`
   - `lefthook.yml` — header adapted: vendored-from line, version note,
     the deliberate-omission note (option B), update procedure
     ("re-copy from remusa/izuru `.lefthook/` — or estate-guards v1 —
     and bump the version note").
2. **Toolchain**: add `lefthook` to `mise.toml` `[tools]` (sudare already
   pins rust there; izuru doesn't pin lefthook, but sudare's mise file
   exists for exactly this). README gains one line: "`lefthook install`
   after clone" (mirrors izuru README).
3. **Verify**:
   - Each vendored script's `--self-test` passes (bash guards).
   - Fresh-clone test in `/tmp`: `lefthook install`, then (i) commit with
     a non-conventional subject → refused; (ii) conventional commit →
     allowed; (iii) simulate a merge-commit push to master → refused by
     `check-push-linear` (throwaway clone, never the real remote).
   - In this repo: a normal direct commit + push still passes (guards
     are client-side only; CI unaffected).
   - Confirm interaction with the global dispatcher shim on vulcan
     (hooksPath → shim → `.git/hooks/` lefthook shims): run `lefthook
     install` here and prove a bad subject is refused in the real checkout.
4. **Land**: one commit for the vendoring (`chore(hooks): vendor estate
   guards …` — config-shaped, so not a docs commit), docs line in README
   in the same commit or a following `docs` commit. No version bump
   (no binary change); rides the next release's notes if mentioned.

## Explicitly out of scope

- Branch protection / required checks on GitHub (server-side; different
  mechanism, and CI `Build spike` already runs on every push).
- The `commitlint`/`nix shell` variant from homelab's `lefthook.yml` —
  izuru's POSIX-sh `commit-msg` shim is the vendored form precisely
  because it needs no toolchain.
- Apollo: it holds only the installed exe, no sudare clone; guards are
  author-side and don't affect deployment.

## Implementation record (2026-12-31)

- Scope **B**, **2 scripts**, **lefthook pinned in `mise.toml`**
  (`lefthook@2.3.3`): `.lefthook/commit-msg/commit-msg`,
  `.lefthook/pre-push/check-push-linear.sh`, `lefthook.yml` copied from
  remusa/izuru HEAD (`872b685a8`) with the header adapted to sudare.
- Verified: script-level bad/good subjects; refusal end-to-end in the
  real checkout through the estate delegate shim; fresh-clone test —
  `lefthook install`, bad subject refused, good subject lands, merge
  commit push to master refused by `check-push-linear`.
- Estate-host install quirk found: with the global delegate
  `core.hooksPath` (shims symlinked into the read-only nix store),
  plain `lefthook install` fails trying to rename the store files.
  Install by temporarily pointing the repo-local `core.hooksPath` at
  `.git/hooks`, installing, then unsetting — the delegate then forwards
  to the lefthook shims as designed. Fresh clones without the delegate
  just run `lefthook install`.

## Open questions for approval (answered)

1. Scope: **B** (recommended) — adopted.
2. If B: vendor **2 scripts** — adopted.
3. Pin lefthook in `mise.toml` — adopted (2.3.3).
