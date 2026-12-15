#!/usr/bin/env bash
# model-catalogue.sh STEP DIR: the steps of .github/workflows/model-catalogue.yml, each runnable by hand; DIR is the bake's folder.
#   previous  the list and the state of the last bake, from the data branch; before there is
#             one, the list built into this checkout, so that no file it judged is judged again
#   bake      the bake itself
#   publish   commits the list and the state to the data branch if they changed; refuses a list
#             with fewer than half the models of the published one unless ALLOW_SHRINK is true
# CATALOGUE_REMOTE (default origin), CATALOGUE_BRANCH (default model-catalogue-data) and
# ARNIS_BIN (default target/release/arnis) say where.
set -euo pipefail

step=${1:?step}
dir=${2:?folder}
remote=${CATALOGUE_REMOTE:-origin}
branch=${CATALOGUE_BRANCH:-model-catalogue-data}
bin=${ARNIS_BIN:-target/release/arnis}
state="catalogue.json elements.json"

models() {
  python3 -c 'import json, sys; print(len(json.load(open(sys.argv[1], encoding="utf-8"))["models"]))' "$1"
}

case $step in
  previous)
    mkdir -p "$dir"
    if git fetch --quiet --depth 1 "$remote" "$branch" 2>/dev/null; then
      git show FETCH_HEAD:model_catalogue.json > "$dir/model_catalogue.json"
      for f in $state; do
        # A file the branch lacks is left empty, which the bake reads as none.
        git show "FETCH_HEAD:state/$f" > "$dir/$f" 2>/dev/null || true
      done
      echo "previous list from $branch: $(models "$dir/model_catalogue.json") models"
    else
      cp assets/model_catalogue.json "$dir/model_catalogue.json"
      echo "no $branch yet: starting from the built-in list, $(models "$dir/model_catalogue.json") models"
    fi
    ;;
  bake)
    "$bin" --bake-model-catalogue "$dir"
    ;;
  publish)
    # Read as data only: nothing of the bake's output is run here.
    as_of=$(python3 -c 'import json, re, sys; a = json.load(open(sys.argv[1], encoding="utf-8")).get("as_of", ""); print(a if re.fullmatch(r"[0-9TZ:.+-]{1,40}", a) else "an unreadable time")' "$dir/model_catalogue.json")
    count=$(models "$dir/model_catalogue.json")
    tree=$(mktemp -d)
    before=0
    if git fetch --quiet --depth 1 "$remote" "$branch" 2>/dev/null; then
      git worktree add --quiet --detach "$tree" FETCH_HEAD
      before=$(models "$tree/model_catalogue.json")
    else
      git worktree add --quiet --detach "$tree"
      git -C "$tree" checkout --quiet --orphan "$branch"
      git -C "$tree" rm --quiet -rf . > /dev/null
    fi
    echo "$count models, $before published"
    if [ "$count" -eq 0 ] || { [ $((count * 2)) -lt "$before" ] && [ "${ALLOW_SHRINK:-false}" != true ]; }; then
      git worktree remove --force "$tree"
      echo "the new list holds fewer than half the models of the published one: not published (start the workflow by hand with allow_shrink if that is meant)" >&2
      exit 1
    fi
    mkdir -p "$tree/state"
    cp "$dir/model_catalogue.json" "$tree/model_catalogue.json"
    for f in $state; do
      cp "$dir/$f" "$tree/state/$f"
    done
    git -C "$tree" add model_catalogue.json state
    if git -C "$tree" diff --cached --quiet; then
      echo "nothing changed: nothing published"
    else
      git -C "$tree" -c user.name="github-actions[bot]" \
        -c user.email="41898282+github-actions[bot]@users.noreply.github.com" \
        commit --quiet -m "Model catalogue as of $as_of: $count models"
      git -C "$tree" push --quiet "$remote" "HEAD:refs/heads/$branch"
      echo "published: $count models as of $as_of"
    fi
    git worktree remove --force "$tree"
    ;;
  *)
    echo "unknown step: $step" >&2
    exit 2
    ;;
esac
