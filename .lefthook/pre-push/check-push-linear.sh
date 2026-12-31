#!/usr/bin/env bash
# Refuse to publish merge commits to master.
#
# Why: master is the deploy ref (minerva pulls it with `--ff-only` and rebuilds) and the
# target of a deferred history rewrite (`TODO.md`: un-mix `c055c02f`). Merge commits cost
# twice:
#
#   1. they make that rewrite far riskier — `rebase --rebase-merges` across the ~55 merges
#      added in October 2026 is not a job anyone should take on;
#   2. a merge between two sides that both touched a file keeps BOTH hunks, so a stale
#      version can flow through unchallenged. A rebase re-applies your commit onto current
#      master instead, surfacing the conflict under the commit that caused it.
#
# Observed: six `Merge remote-tracking branch 'origin/master' into HEAD` commits reached
# master from one session on 2026-10-30, each carrying 7-86 files.
#
# The remedy is not "never integrate", it is *rebase instead of merge*:
#
#   git rebase origin/master         # on your own branch, before pushing it to master
#
# If the branch already contains merges, do not rebase it (that rewrites the merge):
# cherry-pick your own commits into a fresh branch off origin/master, as the shared-branch
# recovery your repo policy describes.
#
# Escape hatch, for a merge that is genuinely wanted: put
#   Allow-Merge-Commit: <reason>
# in the body of the tip commit being pushed.

set -uo pipefail

MR="🛑"
fail=0

note() {
  local range="$1" local_sha="$2"
  local merges
  merges=$(git rev-list --merges "$range" 2>/dev/null || true)
  [ -z "$merges" ] && return 0

  if git log -1 --format=%B "$local_sha" 2>/dev/null | grep -qi '^Allow-Merge-Commit:'; then
    return 0
  fi

  fail=1
  {
    echo "$MR pushing merge commits to master"
    echo
    echo "  range: $range"
    git rev-list --merges --format='      %h %s' "$range" | grep -v '^commit ' | head -10
    echo
    echo "  A merge keeps both sides of every conflict, so a stale hunk can land unchallenged,"
    echo "  and it makes the deferred master rewrite (TODO.md, c055c02f) considerably worse."
    echo
    echo "  Fix: rebase your branch onto master instead of merging it:"
    echo "      git fetch origin && git rebase origin/master"
    echo "  If the branch already has merges, do not rebase it — cherry-pick your own commits"
    echo "  into a fresh branch off origin/master (see your repo policy, shared-branch recovery)."
    echo
    echo "  Genuinely need the merge? Add a body line 'Allow-Merge-Commit: <reason>' to the"
    echo "  tip commit and push again."
  } >&2
}

if [ -t 0 ]; then
  # Interactive (run by hand): ignore stdin.
  push_data=""
else
  # Under git the hook receives '<local ref> <local sha> <remote ref> <remote sha>' lines;
  # lefthook may consume or omit stdin, and /dev/null yields empty — both fall through to
  # the local-tracking-ref path below, never to a silent pass.
  push_data=$(cat 2>/dev/null || true)
fi

if [ -z "$push_data" ]; then
  base=$(git rev-parse --verify -q origin/master || true)
  if [ -z "$base" ]; then
    echo "⚠️  check-push-linear: no origin/master and no push refs on stdin — cannot check." >&2
    echo "    Verify by hand: git rev-list --merges <base>..HEAD" >&2
    exit 0
  fi
  note "$base..HEAD" HEAD
else
  while read -r local_ref local_sha remote_ref remote_sha; do
    [ -z "${local_ref:-}" ] && continue
    [ "${local_sha:-}" = "0000000000000000000000000000000000000000" ] && continue
    # Only master matters; feature branches may be shaped however their owner likes.
    [ "$remote_ref" = "refs/heads/master" ] || continue
    # Base = what master already is on the remote; fall back to the local tracking ref
    # (a brand-new remote branch arrives as all-zeros).
    if [ "${remote_sha:-0000000000000000000000000000000000000000}" = "0000000000000000000000000000000000000000" ]; then
      base=$(git rev-parse --verify -q origin/master || git merge-base "$local_sha" HEAD 2>/dev/null || echo "")
    else
      base="$remote_sha"
    fi
    if [ -z "$base" ]; then
      # Fail open but NEVER silently: a guard that quietly passes is the failure mode this
      # repo already hit with lefthook v2 (see the note at the top of lefthook.yml).
      echo "⚠️  check-push-linear: could not determine the base of $remote_ref (no remote sha," >&2
      echo "    no origin/master). Skipping the merge check — verify by hand:" >&2
      echo "      git rev-list --merges origin/master..$local_sha" >&2
      continue
    fi
    note "$base..$local_sha" "$local_sha"
  done <<< "$push_data"
fi

[ "$fail" -eq 0 ] || exit 1
exit 0
