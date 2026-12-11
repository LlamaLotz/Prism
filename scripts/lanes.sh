#!/usr/bin/env bash
#
# Lane integration helper for Prism.
#
# Worktrees and branches:
#   main                    -> this checkout (integration)
#   feature/agent-frontend  -> ../Prism-agent-frontend  (UI lane)
#   feature/agent-backend   -> ../Prism-agent-backend   (Rust lane)
#
# The agents are denied `git push` and `git merge`; this script is for the human.
#
# Usage:
#   scripts/lanes.sh status
#   scripts/lanes.sh merge frontend [--verify=quick|full|none] [--no-push] [--yes]
#   scripts/lanes.sh merge backend  [...]
#   scripts/lanes.sh merge all      [...]
#   scripts/lanes.sh test-merge [frontend|backend|all] [...]
#   scripts/lanes.sh promote [...]
#   scripts/lanes.sh dev-setup
#   scripts/lanes.sh sync [frontend|backend|all]
#   scripts/lanes.sh contract [<sha>]
#
# Global flags:
#   --dry-run          Print commands without running them.
#   --no-push          Merge locally, do not push.
#   --yes, -y          Do not ask for confirmation.
#   --keep-conflicts   Leave a conflicted merge in place instead of aborting.
#   --verify=quick     tsc / cargo check (default).
#   --verify=full      Playwright / cargo test.
#   --verify=none      Skip checks.

set -euo pipefail

FRONTEND_BRANCH="feature/agent-frontend"
BACKEND_BRANCH="feature/agent-backend"
TEST_BRANCH="test"
TEST_WT=""
NODE_LOCK_STAMP="node_modules/.prism-dev-lock"

DRY_RUN=false
NO_PUSH=false
ASSUME_YES=false
KEEP_CONFLICTS=false
VERIFY="quick"

die() { printf 'error: %b\n' "$*" >&2; exit 1; }
say() { printf '%s\n' "$*"; }

usage() {
  sed -n '2,/^$/p' "$0" | sed 's/^# \{0,1\}//'
}

run() {
  if $DRY_RUN; then
    printf '  [dry-run] %s\n' "$*"
    return 0
  fi
  "$@"
}

confirm() {
  $DRY_RUN && return 0
  $ASSUME_YES && return 0
  local reply
  read -r -p "$1 [y/N] " reply
  [[ $reply =~ ^[Yy]$ ]]
}

repo_root() {
  git rev-parse --show-toplevel 2>/dev/null || die "not inside a git repository"
}

# Print the worktree path currently checked out on <branch>.
worktree_for_branch() {
  git -C "$REPO_ROOT" worktree list --porcelain | awk -v b="refs/heads/$1" '
    /^worktree / { wt = substr($0, 10) }
    /^branch / { if ($2 == b) { print wt; exit } }
  '
}

require_clean() {
  local wt=$1
  [[ -n $wt && -d $wt ]] || die "worktree not found: $wt"
  if [[ -n "$(git -C "$wt" status --porcelain)" ]]; then
    die "worktree is dirty: $wt (commit or stash first)"
  fi
}

prepare_main() {
  require_clean "$MAIN_WT"
  local current
  current=$(git -C "$MAIN_WT" branch --show-current)
  [[ $current == "main" ]] || die "main worktree is on '$current'; switch it to main first"
  run git -C "$MAIN_WT" fetch origin
  run git -C "$MAIN_WT" pull --ff-only origin main
}

ahead_count() {
  git -C "$MAIN_WT" rev-list --count "main..$1"
}

verify_lane() {
  local lane=$1 wt=$2 cmd dir=$2
  case "$VERIFY" in
    none) return 0 ;;
    quick)
      if [[ $lane == frontend ]]; then cmd='npx tsc --noEmit'; else cmd='cargo check'; fi
      ;;
    full)
      if [[ $lane == frontend ]]; then
        cmd='npx tsc --noEmit && npx playwright test'
      else
        cmd='cargo test'
      fi
      ;;
    *) die "invalid --verify mode: $VERIFY (use quick, full, or none)" ;;
  esac
  [[ $lane == backend ]] && dir="$wt/src-tauri"
  if $DRY_RUN; then
    printf '  [dry-run] (cd %s && %s)\n' "$dir" "$cmd"
    return 0
  fi
  ( cd "$dir" && eval "$cmd" )
}

node_modules_current() {
  local wt=$1 want have
  [[ -f "$wt/package-lock.json" ]] || return 1
  want=$(git -C "$wt" hash-object package-lock.json)
  have=$(cat "$wt/$NODE_LOCK_STAMP" 2>/dev/null || true)
  [[ -d "$wt/node_modules" && $have == "$want" ]]
}

# Lane merges can add dependencies without updating the main worktree's
# install. Verifying with stale node_modules produces misleading errors such
# as "Cannot find module 'glisse'" cascading into implicit-any failures.
ensure_node_modules() {
  local wt=$1 want
  [[ -f "$wt/package-lock.json" ]] || return 0
  node_modules_current "$wt" && return 0
  want=$(git -C "$wt" hash-object package-lock.json)
  if $DRY_RUN; then
    printf '  [dry-run] (cd %s && npm ci)\n' "$wt"
    return 0
  fi
  say "Frontend dependencies in $wt are stale; running npm ci"
  ( cd "$wt" && npm ci ) || die "npm ci failed in $wt"
  printf '%s\n' "$want" > "$wt/$NODE_LOCK_STAMP"
}

# Verify the merged result in the main worktree (it has node_modules/target).
verify_merged() {
  local cmd
  case "$VERIFY" in
    none) return 0 ;;
    quick) cmd='npx tsc --noEmit && (cd src-tauri && cargo check)' ;;
    full)  cmd='npx playwright test && (cd src-tauri && cargo test)' ;;
    *) die "invalid --verify mode: $VERIFY (use quick, full, or none)" ;;
  esac
  if $DRY_RUN; then
    printf '  [dry-run] (cd %s && %s)\n' "$MAIN_WT" "$cmd"
    return 0
  fi
  ensure_node_modules "$MAIN_WT"
  ( cd "$MAIN_WT" && eval "$cmd" )
}

# Sibling worktree used for the test branch, e.g. ../Prism-test.
test_worktree_path() {
  printf '%s\n' "$(dirname "$REPO_ROOT")/$(basename "$REPO_ROOT")-$TEST_BRANCH"
}

# Ensure a worktree is checked out on the test branch; sets TEST_WT.
prepare_test() {
  local wt
  wt=$(worktree_for_branch "$TEST_BRANCH")
  if [[ -z $wt ]]; then
    wt=$(test_worktree_path)
    if [[ -e $wt ]]; then
      die "$wt exists but is not the $TEST_BRANCH worktree; remove it or check out $TEST_BRANCH there"
    fi
    run git -C "$REPO_ROOT" fetch origin
    say "Creating worktree for $TEST_BRANCH at $wt"
    if git -C "$REPO_ROOT" show-ref --verify --quiet "refs/heads/$TEST_BRANCH"; then
      run git -C "$REPO_ROOT" worktree add "$wt" "$TEST_BRANCH"
    elif git -C "$REPO_ROOT" show-ref --verify --quiet "refs/remotes/origin/$TEST_BRANCH"; then
      run git -C "$REPO_ROOT" worktree add --track -b "$TEST_BRANCH" "$wt" "origin/$TEST_BRANCH"
    else
      run git -C "$REPO_ROOT" worktree add -b "$TEST_BRANCH" "$wt" origin/main
    fi
    if $DRY_RUN; then
      TEST_WT=$wt
      return 0
    fi
    [[ -d $wt ]] || die "failed to create the $TEST_BRANCH worktree at $wt"
  fi
  require_clean "$wt"
  TEST_WT=$wt
}

# Bring the test worktree up to date with origin/test.
refresh_test() {
  local wt=$1
  if [[ ! -d $wt ]]; then
    if $DRY_RUN; then
      printf '  [dry-run] (cd %s && git fetch origin && git merge --ff-only origin/%s)\n' "$wt" "$TEST_BRANCH"
      return 0
    fi
    die "test worktree not found: $wt"
  fi
  run git -C "$wt" fetch origin
  if ! git -C "$wt" show-ref --verify --quiet "refs/remotes/origin/$TEST_BRANCH"; then
    return 0
  fi
  if ! run git -C "$wt" merge --ff-only "origin/$TEST_BRANCH"; then
    die "$TEST_BRANCH has diverged from origin/$TEST_BRANCH; reconcile it manually"
  fi
}

# Keep the test branch based on the latest main before staging lane merges.
update_test_from_main() {
  local wt=$1 ref=$TEST_BRANCH
  git -C "$REPO_ROOT" show-ref --verify --quiet "refs/heads/$TEST_BRANCH" \
    || ref="origin/$TEST_BRANCH"
  if git -C "$REPO_ROOT" merge-base --is-ancestor origin/main "$ref" 2>/dev/null; then
    return 0
  fi
  if [[ ! -d $wt ]]; then
    if $DRY_RUN; then
      printf '  [dry-run] (cd %s && git merge --no-edit origin/main)\n' "$wt"
      return 0
    fi
    die "test worktree not found: $wt"
  fi
  run git -C "$wt" merge --no-edit origin/main
}

# Shared contract rules for a lane branch.
check_lane_rules() {
  local lane=$1 branch=$2 wt=$3
  # The frontend must never edit the contract.
  if [[ $lane == frontend ]] && ! git -C "$wt" diff --quiet main...HEAD -- docs/IPC_CONTRACT.md; then
    die "$branch changes docs/IPC_CONTRACT.md; only the backend lane may edit it"
  fi
  # A backend contract change must be promoted alone before backend code lands.
  if [[ $lane == backend ]] && ! git -C "$wt" diff --quiet main...HEAD -- docs/IPC_CONTRACT.md; then
    die "$branch changes docs/IPC_CONTRACT.md; promote it first with: scripts/lanes.sh contract"
  fi
}

# Install dependencies inside the test worktree and stamp the lockfile hash.
install_test_deps() {
  local wt=$1 want=$2
  if $DRY_RUN; then
    printf '  [dry-run] (cd %s && npm ci)\n' "$wt"
    return 0
  fi
  ( cd "$wt" && npm ci ) || return 1
  printf '%s\n' "$want" > "$wt/$NODE_LOCK_STAMP"
}

# Share a gitignored directory from the main checkout into the test worktree.
link_shared_dir() {
  local name=$1 src=$2 dest=$3
  [[ -d $src ]] || die "$name is missing in $MAIN_WT; run the app there once first"
  if [[ -L $dest ]]; then
    run ln -sfn "$src" "$dest" || return 1
    say "linked $name -> $src"
  elif [[ -e $dest ]]; then
    say "$name already exists in $TEST_WT as a real directory; leaving it"
  else
    run mkdir -p "$(dirname "$dest")" || return 1
    run ln -s "$src" "$dest" || return 1
    say "linked $name -> $src"
  fi
}

# Prepare the test worktree so `npm run dev` works there.
setup_test_dev() {
  local t want have
  prepare_test
  t=$TEST_WT

  if [[ ! -d "$MAIN_WT/node_modules" ]]; then
    die "main checkout has no node_modules; run npm install in $MAIN_WT first"
  fi

  want=$(git hash-object "$t/package-lock.json")
  if [[ -L $t/node_modules ]]; then
    if cmp -s "$t/package-lock.json" "$MAIN_WT/package-lock.json" \
      && node_modules_current "$MAIN_WT"; then
      run ln -sfn "$MAIN_WT/node_modules" "$t/node_modules" || return 1
      say "linked node_modules -> $MAIN_WT/node_modules"
    else
      say "package-lock.json or main dependencies are stale; installing dependencies in $t"
      run rm -f "$t/node_modules" || return 1
      install_test_deps "$t" "$want" || return 1
    fi
  elif [[ -d $t/node_modules ]]; then
    have=$(cat "$t/$NODE_LOCK_STAMP" 2>/dev/null || true)
    if [[ $have != "$want" ]]; then
      say "dependencies in $t are stale; running npm ci"
      install_test_deps "$t" "$want" || return 1
    else
      say "node_modules already installed in $t"
    fi
  elif cmp -s "$t/package-lock.json" "$MAIN_WT/package-lock.json" \
    && node_modules_current "$MAIN_WT"; then
    run ln -s "$MAIN_WT/node_modules" "$t/node_modules" || return 1
    say "linked node_modules -> $MAIN_WT/node_modules"
  else
    install_test_deps "$t" "$want" || return 1
  fi

  link_shared_dir src-tauri/target "$MAIN_WT/src-tauri/target" "$t/src-tauri/target" || return 1
  link_shared_dir src-tauri/src/ingest/target "$MAIN_WT/src-tauri/src/ingest/target" "$t/src-tauri/src/ingest/target" || return 1

  say "Test worktree ready: cd $t && npm run dev"
}

status_cmd() {
  local wt current dirty counts behind ahead
  say "repo: $REPO_ROOT"

  wt=$MAIN_WT
  current=$(git -C "$wt" branch --show-current)
  dirty=clean
  [[ -n "$(git -C "$wt" status --porcelain)" ]] && dirty=dirty
  counts=$(git -C "$wt" rev-list --left-right --count "origin/main...main" 2>/dev/null || true)
  if [[ -n $counts ]]; then
    IFS=$'\t' read -r behind ahead <<< "$counts"
    say "$(printf '%-10s %-6s %s ahead / %s behind origin/main' "main" "$dirty" "$ahead" "$behind")"
  else
    say "$(printf '%-10s %-6s (origin/main not available)' "main" "$dirty")"
  fi
  [[ $current == "main" ]] || say "WARNING: main worktree is checked out on '$current'"

  local lane branch
  for lane in frontend backend; do
    if [[ $lane == frontend ]]; then branch=$FRONTEND_BRANCH; else branch=$BACKEND_BRANCH; fi
    wt=$(worktree_for_branch "$branch")
    if [[ -z $wt ]]; then
      say "$(printf '%-10s %-6s no worktree for %s' "$lane" "-" "$branch")"
      continue
    fi
    dirty=clean
    [[ -n "$(git -C "$wt" status --porcelain)" ]] && dirty=dirty
    counts=$(git -C "$wt" rev-list --left-right --count "main...$branch")
    IFS=$'\t' read -r behind ahead <<< "$counts"
    say "$(printf '%-10s %-6s %s ahead / %s behind main   %s' "$lane" "$dirty" "$ahead" "$behind" "$wt")"
  done

  local t_wt t_counts t_behind t_ahead
  t_wt=$(worktree_for_branch "$TEST_BRANCH")
  if [[ -z $t_wt ]]; then
    say "$(printf '%-10s %-6s no worktree for %s' "$TEST_BRANCH" "-" "$TEST_BRANCH")"
  else
    dirty=clean
    [[ -n "$(git -C "$t_wt" status --porcelain)" ]] && dirty=dirty
    t_counts=$(git -C "$t_wt" rev-list --left-right --count "main...$TEST_BRANCH")
    IFS=$'\t' read -r t_behind t_ahead <<< "$t_counts"
    say "$(printf '%-10s %-6s %s ahead / %s behind main   %s' "$TEST_BRANCH" "$dirty" "$t_ahead" "$t_behind" "$t_wt")"
  fi
}

merge_lane() {
  local lane=$1 branch=$2 wt n action
  if [[ $lane == frontend ]]; then branch=$FRONTEND_BRANCH; else branch=$BACKEND_BRANCH; fi
  wt=$(worktree_for_branch "$branch")
  [[ -n $wt ]] || die "no worktree found for $branch"

  require_clean "$wt"
  prepare_main
  n=$(ahead_count "$branch")
  if (( n == 0 )); then
    say "$branch has no commits ahead of main; nothing to merge"
    return 0
  fi

  check_lane_rules "$lane" "$branch" "$wt"

  action="Merge $branch into main"
  $NO_PUSH || action+=" and push"
  confirm "$action?"
  verify_lane "$lane" "$wt"

  $NO_PUSH || run git -C "$wt" push -u origin "$branch"

  if ! run git -C "$MAIN_WT" merge --no-ff "$branch" -m "merge($lane): $branch"; then
    if $KEEP_CONFLICTS; then
      die "merge conflict; resolve it in $MAIN_WT"
    fi
    git -C "$MAIN_WT" merge --abort >/dev/null 2>&1 || true
    die "merge conflict; aborted. Re-run with --keep-conflicts to resolve in place"
  fi

  $NO_PUSH || run git -C "$MAIN_WT" push origin main
  say "Merged $branch."
  say "Before the next task on the other lane run: scripts/lanes.sh sync <lane>"
}

# Stage lane work on the test branch instead of main.
test_merge_lane() {
  local lane=$1 branch=$2 wt t action
  if [[ $lane == frontend ]]; then branch=$FRONTEND_BRANCH; else branch=$BACKEND_BRANCH; fi
  wt=$(worktree_for_branch "$branch")
  [[ -n $wt ]] || die "no worktree found for $branch"
  require_clean "$wt"
  check_lane_rules "$lane" "$branch" "$wt"

  action="Merge $branch into $TEST_BRANCH"
  $NO_PUSH || action+=" and push"
  confirm "$action?"
  verify_lane "$lane" "$wt"

  prepare_test
  t=$TEST_WT
  refresh_test "$t"
  update_test_from_main "$t"

  if ! run git -C "$t" merge --no-ff "$branch" -m "test-merge($lane): $branch"; then
    if $KEEP_CONFLICTS; then
      die "merge conflict; resolve it in $t"
    fi
    git -C "$t" merge --abort >/dev/null 2>&1 || true
    die "merge conflict; aborted. Re-run with --keep-conflicts to resolve in place"
  fi

  $NO_PUSH || run git -C "$t" push origin "$TEST_BRANCH"
  say "Merged $branch into $TEST_BRANCH."
  if ! setup_test_dev; then
    say "warning: could not prepare $t for dev; run scripts/lanes.sh dev-setup"
  fi
  say "Test it, then run: scripts/lanes.sh promote"
}

# Promote the test branch into main once it has been verified.
promote_cmd() {
  local t n ref=$TEST_BRANCH
  prepare_main
  prepare_test
  t=$TEST_WT
  refresh_test "$t"

  git -C "$REPO_ROOT" show-ref --verify --quiet "refs/heads/$TEST_BRANCH" \
    || ref="origin/$TEST_BRANCH"
  n=$(git -C "$MAIN_WT" rev-list --count "main..$ref")
  if (( n == 0 )); then
    say "$TEST_BRANCH has no commits ahead of main; nothing to promote"
    return 0
  fi

  confirm "Merge $TEST_BRANCH into main and push?"
  if ! run git -C "$MAIN_WT" merge --no-ff "$TEST_BRANCH" -m "promote(test): merge $TEST_BRANCH into main"; then
    if $KEEP_CONFLICTS; then
      die "merge conflict; resolve it in $MAIN_WT"
    fi
    git -C "$MAIN_WT" merge --abort >/dev/null 2>&1 || true
    die "merge conflict; aborted. Re-run with --keep-conflicts to resolve in place"
  fi

  if ! verify_merged; then
    die "verification failed after merging $TEST_BRANCH into main; main was NOT pushed.\nFix forward or reset with: git -C $MAIN_WT reset --hard ORIG_HEAD"
  fi

  $NO_PUSH || run git -C "$MAIN_WT" push origin main
  say "Promoted $TEST_BRANCH into main."
  say "Before the next task on a lane run: scripts/lanes.sh sync all"
}

sync_lane() {
  local branch=$1 wt
  wt=$(worktree_for_branch "$branch")
  [[ -n $wt ]] || die "no worktree found for $branch"
  require_clean "$wt"

  run git -C "$wt" fetch origin
  if git -C "$wt" merge-base --is-ancestor origin/main HEAD; then
    say "$branch already contains origin/main"
    return 0
  fi
  if ! run git -C "$wt" merge --no-edit origin/main; then
    git -C "$wt" merge --abort >/dev/null 2>&1 || true
    die "sync conflict in $wt; merge aborted"
  fi
  say "$branch synced with origin/main"
}

contract_cmd() {
  local sha=${1:-} wt files
  wt=$(worktree_for_branch "$BACKEND_BRANCH")
  [[ -n $wt ]] || die "no worktree found for $BACKEND_BRANCH"
  require_clean "$wt"
  prepare_main

  if [[ -z $sha ]]; then
    sha=$(git -C "$wt" log -1 --format=%H "$BACKEND_BRANCH" --not main -- docs/IPC_CONTRACT.md)
  fi
  [[ -n $sha ]] || die "no contract commit ahead of main found on $BACKEND_BRANCH"

  git -C "$wt" merge-base --is-ancestor "$sha" "$BACKEND_BRANCH" \
    || die "$sha is not on $BACKEND_BRANCH"

  files=$(git -C "$wt" show --pretty=format: --name-only "$sha" | sed '/^$/d')
  if [[ $files != "docs/IPC_CONTRACT.md" ]]; then
    die "commit $sha touches more than docs/IPC_CONTRACT.md:\n$files"
  fi

  if git -C "$MAIN_WT" diff --quiet "$sha" main -- docs/IPC_CONTRACT.md; then
    say "main already has the contract content from $sha; nothing to do"
    return 0
  fi

  confirm "Cherry-pick contract commit $sha onto main?"
  if ! run git -C "$MAIN_WT" cherry-pick "$sha"; then
    git -C "$MAIN_WT" cherry-pick --abort >/dev/null 2>&1 || true
    die "contract cherry-pick conflicted; aborted"
  fi
  $NO_PUSH || run git -C "$MAIN_WT" push origin main
  say "Contract promoted."
  say "Now run: scripts/lanes.sh sync all"
}

# --- main -------------------------------------------------------------------

REPO_ROOT=$(repo_root)
MAIN_WT=$(worktree_for_branch main)
[[ -n $MAIN_WT ]] || die "could not find the main worktree"

POSITIONAL=()
for arg in "$@"; do
  case "$arg" in
    --dry-run)          DRY_RUN=true ;;
    --no-push)          NO_PUSH=true ;;
    --yes|-y)           ASSUME_YES=true ;;
    --keep-conflicts)   KEEP_CONFLICTS=true ;;
    --verify=quick|--verify=full|--verify=none) VERIFY="${arg#--verify=}" ;;
    --verify=*)         die "invalid --verify value: ${arg#--verify=}" ;;
    -h|--help)          usage; exit 0 ;;
    --*)                die "unknown option: $arg" ;;
    *)                  POSITIONAL+=("$arg") ;;
  esac
done

COMMAND=${POSITIONAL[0]:-help}
TARGET=${POSITIONAL[1]:-}

case "$COMMAND" in
  status)
    status_cmd
    ;;
  merge)
    case "$TARGET" in
      frontend|ui) merge_lane frontend "$FRONTEND_BRANCH" ;;
      backend|api|rust) merge_lane backend "$BACKEND_BRANCH" ;;
      all)
        merge_lane frontend "$FRONTEND_BRANCH"
        merge_lane backend "$BACKEND_BRANCH"
        ;;
      *) die "usage: scripts/lanes.sh merge <frontend|backend|all>" ;;
    esac
    ;;
  test-merge|merge-test)
    case "$TARGET" in
      frontend|ui) test_merge_lane frontend "$FRONTEND_BRANCH" ;;
      backend|api|rust) test_merge_lane backend "$BACKEND_BRANCH" ;;
      all)
        test_merge_lane frontend "$FRONTEND_BRANCH"
        test_merge_lane backend "$BACKEND_BRANCH"
        ;;
      *) die "usage: scripts/lanes.sh test-merge <frontend|backend|all>" ;;
    esac
    ;;
  promote)
    promote_cmd
    ;;
  dev-setup|setup-dev)
    setup_test_dev
    ;;
  sync)
    case "${TARGET:-all}" in
      frontend|ui) sync_lane "$FRONTEND_BRANCH" ;;
      backend|api|rust) sync_lane "$BACKEND_BRANCH" ;;
      all)
        require_clean "$(worktree_for_branch "$FRONTEND_BRANCH")"
        require_clean "$(worktree_for_branch "$BACKEND_BRANCH")"
        sync_lane "$FRONTEND_BRANCH"
        sync_lane "$BACKEND_BRANCH"
        ;;
      *) die "usage: scripts/lanes.sh sync [frontend|backend|all]" ;;
    esac
    ;;
  contract)
    contract_cmd "$TARGET"
    ;;
  help|-h|--help)
    usage
    ;;
  *)
    die "unknown command: $COMMAND (try: scripts/lanes.sh help)"
    ;;
esac
