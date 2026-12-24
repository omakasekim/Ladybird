#!/usr/bin/env bash
# Publishes the packages that GitHub has made of a tag (.github/workflows/release.yml), as the person
# that `gh` is logged in as.
#
#   packaging/publish.sh v1.2.3          after `git push origin v1.2.3`
#   packaging/publish.sh --rehearse ID   the same with run ID of that workflow, up to a draft that only the
#                                        owners see; it is deleted again
#
# It waits until the run is done. Then it downloads the packages, compares their checksums, and makes a draft;
# compares what has arrived there, and only then makes it public. If anything goes wrong before that, the draft
# is deleted and nothing was published.
#
# At the end the cask and the formula of the version are in packaging/homebrew, to be committed.
set -euo pipefail
cd "$(dirname "$0")/.."
usage() { awk 'NR > 1 { if (!/^#/) exit; sub(/^# ?/, ""); print }' "$0"; exit 2; }
die() { echo "publish: $1" >&2; exit 1; }

tag="" run="" draft=""
case "${1:-}" in
    --rehearse) [ $# = 2 ] && [[ $2 =~ ^[0-9]+$ ]] || usage; run=$2 ;;
    v*) [ $# = 1 ] && [[ $1 =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || usage; tag=$1 ;;
    *) usage ;;
esac
new=$(mktemp -d "${TMPDIR:-/tmp}/lb-publish.XXXXXX")
finish() {
    [ -z "$draft" ] || gh release delete "$draft" --yes
    case "$new" in */lb-publish.??????) rm -rf -- "${new:?}" ;; esac
}
trap finish EXIT
me=$(gh api user --jq .login) || die "gh is not logged in"

# ---- the run

if [ -n "$tag" ]; then
    commit=$(git ls-remote origin "refs/tags/$tag" "refs/tags/$tag^{}" | tail -1 | cut -f1)
    [ -n "$commit" ] || die "GitHub has no tag $tag"
    if [ "$(gh release view "$tag" --json isDraft --jq .isDraft 2>/dev/null)" = false ]; then
        die "$tag is published already"
    fi
    for _ in $(seq 30); do
        run=$(gh run list --workflow release.yml --event push --branch "$tag" --commit "$commit" --limit 1 \
            --json databaseId --jq '.[].databaseId')
        [ -z "$run" ] || break
        sleep 4
    done
    [ -n "$run" ] || die "no run of the release workflow for $tag ($commit)"
fi
url=$(gh run view "$run" --json url --jq .url)
echo "waiting for $url"
# GitHub gives a job its Mac within seconds, or none at all: a quarter of an hour later the job is dropped, while one
# that is asked for again may get a Mac at once. So a run in which nothing happens for a minute is started again; what
# has succeeded in it stays.
again=0 idle=0
while :; do
    state=$(gh run view "$run" --json status,conclusion,jobs --jq '
        if .conclusion == "success" then "done"
        elif any(.jobs[]; .status == "completed" and .conclusion != "success" and (.steps | length) > 0) then "failed"
        elif .status == "completed" then "dropped"
        elif any(.jobs[]; .status == "in_progress") then "works"
        else "idle" end') || state=unknown
    case "$state" in
        done) break ;;
        failed) die "the run has failed: $url" ;;
        dropped)
            [ "$again" -lt 40 ] || die "GitHub has no computer for a job: $url"
            again=$((again + 1)) idle=0
            echo "GitHub had no computer free for a job: once more ($again)"
            # `again.yml` may have been quicker.
            gh run rerun "$run" --failed || true
            ;;
        idle)
            idle=$((idle + 1))
            if [ "$idle" = 4 ]; then
                idle=0
                gh run cancel "$run" || true
            fi
            ;;
        works) idle=0 ;;
    esac
    sleep 20
done

# ---- the packages

gh run download "$run" --pattern 'release-*' --dir "$new"
folder=$(cd "$new" && ls -d release-*)
v=${folder#release-}
[ -z "$tag" ] || [ "$tag" = "v$v" ] || die "the run has made $v, not $tag"
folder=$new/$folder
packages=("Ladybird-$v-macos-arm64.zip" "ladybird-$v-aarch64-linux.tar.gz" "ladybird-$v-x86_64-linux.tar.gz")
[ "$(cut -d' ' -f3 "$folder/SHA256SUMS" | tr '\n' ' ')" = "${packages[*]} " ] || die "SHA256SUMS does not name the packages"
(cd "$folder" && shasum -a 256 -c SHA256SUMS)

# ---- the release

if [ -n "$tag" ]; then
    name=$tag
    where=(--verify-tag --title "Ladybird $v")
else
    name=rehearsal-$run
    where=(--target "$(gh run view "$run" --json headSha --jq .headSha)" --title "Rehearsal of Ladybird $v")
fi
if gh release view "$name" >/dev/null 2>&1; then die "there is a draft of $name already: gh release delete $name"; fi
draft=$name
gh release create "$name" --draft --notes-file "$folder/text.md" "${where[@]}" \
    "${packages[@]/#/$folder/}" "$folder/SHA256SUMS" "$folder/ladybird-terminal.rb" "$folder/ladybird-cli.rb" >/dev/null
# GitHub counts the checksums of what has arrived itself.
gh release view "$name" --json assets \
    --jq '.assets[] | select(.name | test("^[Ll]adybird-[0-9]")) | "\(.digest | sub("sha256:"; ""))  \(.name)"' |
    sort >"$new/arrived"
sort "$folder/SHA256SUMS" | diff - "$new/arrived" || die "what has arrived is not what was sent"
if [ -z "$tag" ]; then
    echo "REHEARSAL PASSED ($v, as $me)"
    exit 0
fi
gh release edit "$tag" --draft=false >/dev/null
draft=""
cp "$folder/ladybird-terminal.rb" packaging/homebrew/Casks/
cp "$folder/ladybird-cli.rb" packaging/homebrew/Formula/
echo "PUBLISHED $(gh release view "$tag" --json url --jq .url) (as $me)"
