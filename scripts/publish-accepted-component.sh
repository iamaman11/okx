#!/usr/bin/env bash
# Publish only the exact accepted PR component; never build, install or repack.
set -euo pipefail
owner="${1:?component owner required}"
case "$owner" in
  research)
    required='["plan","dependency-audit","architecture-checks","research-tests","research-ipc","research-lint","research-build","cloudflare-mcp","ci"]'
    skipped='[]'
    ;;
  engine)
    required='["plan","dependency-audit","architecture-checks","portable-tests","engine-finance","engine-isolation","windows-tests (engine)","windows-tests (execution)","windows-build","ci"]'
    skipped='["draft-checks","control-build","control-tests","research-tests","research-ipc","research-lint","research-build","cloudflare-mcp"]'
    ;;
  *) echo 'UNSUPPORTED_COMPONENT_OWNER' >&2; exit 1 ;;
esac
set -euo pipefail
[[ "$ACCEPTED_MAIN" =~ ^[0-9a-f]{40}$ ]]
test "$(git rev-parse HEAD)" = "$ACCEPTED_MAIN"
current="$(gh api "/repos/$GITHUB_REPOSITORY/branches/main" --jq .commit.sha)"
if [[ "$current" != "$ACCEPTED_MAIN" ]]; then
  echo 'Main advanced; the newer accepted run owns publication.'
  exit 0
fi
prs="$(gh api "/repos/$GITHUB_REPOSITORY/commits/$ACCEPTED_MAIN/pulls")"
test "$(jq -r --arg main "$ACCEPTED_MAIN" '[.[] | select(.merged_at != null and .merge_commit_sha == $main and .base.ref == "main")] | length' <<<"$prs")" = 1
head="$(jq -r --arg main "$ACCEPTED_MAIN" '[.[] | select(.merged_at != null and .merge_commit_sha == $main and .base.ref == "main")] | .[0].head.sha' <<<"$prs")"
[[ "$head" =~ ^[0-9a-f]{40}$ ]]
main_tree="$(gh api "/repos/$GITHUB_REPOSITORY/git/commits/$ACCEPTED_MAIN" --jq .tree.sha)"
head_tree="$(gh api "/repos/$GITHUB_REPOSITORY/git/commits/$head" --jq .tree.sha)"
[[ "$main_tree" =~ ^[0-9a-f]{40}$ ]]
test "$main_tree" = "$head_tree"
runs="$(gh api --method GET "/repos/$GITHUB_REPOSITORY/actions/runs" \
  -f head_sha="$head" -f event=pull_request -f per_page=100)"
run_id=''; run_attempt=''; artifact_id=''; artifact_digest=''
while IFS=$'\t' read -r candidate attempt; do
  [[ "$candidate" =~ ^[1-9][0-9]*$ && "$attempt" == 1 ]] || continue
  jobs="$(gh api "/repos/$GITHUB_REPOSITORY/actions/runs/$candidate/attempts/$attempt/jobs?per_page=100")"
  # The same Ready attempt must contain every required owner/gate.
  # Each owner has one exact current Ready roster.
  if ! jq -e --arg head "$head" --argjson run "$candidate" --argjson required "$required" --argjson skipped "$skipped" '
    .total_count == (.jobs | length) and .total_count < 100 and
    ([.jobs[].name] | unique | length) == .total_count and
    all(.jobs[]; .run_id == $run and .head_sha == $head and .run_attempt == 1) and
    ([.jobs[] | select(.status == "completed" and .conclusion == "success") | .name] as $ok |
        all($required[]; . as $needed | $ok | index($needed) != null)) and
      ([.jobs[] | select(.status == "completed" and .conclusion == "skipped") | .name] as $omitted |
        all($skipped[]; . as $needed | $omitted | index($needed) != null))
    ' <<<"$jobs" >/dev/null; then
    continue
  fi
  artifacts="$(gh api "/repos/$GITHUB_REPOSITORY/actions/runs/$candidate/artifacts?per_page=100")"
  exact="$(jq -c --arg name "okx-$owner-component-$head" --arg head "$head" --argjson run "$candidate" '
    if .total_count != (.artifacts | length) or .total_count >= 100 then
      empty
    else [.artifacts[] | select(.name == $name and .expired == false and
      .workflow_run.id == $run and .workflow_run.repository_id == 1388071566 and
      .workflow_run.head_repository_id == 1388071566 and
      .workflow_run.head_sha == $head)] |
    if length == 1 then .[0] else empty end end' <<<"$artifacts")"
  [[ -n "$exact" ]] || continue
  id="$(jq -r .id <<<"$exact")"
  digest="$(jq -r .digest <<<"$exact")"
  if [[ "$id" =~ ^[1-9][0-9]*$ && "$digest" =~ ^sha256:[0-9a-f]{64}$ ]]; then
    run_id="$candidate"; run_attempt="$attempt"; artifact_id="$id"; artifact_digest="$digest"
    break
  fi
done < <(jq -r --arg head "$head" '
  .workflow_runs[] | select(.name == "CI" and
    (.path | test("^\\.github/workflows/ci\\.yml(@[A-Za-z0-9_][A-Za-z0-9_.-]*(/[A-Za-z0-9_][A-Za-z0-9_.-]*)*)?$")) and
    .event == "pull_request" and .conclusion == "success" and .status == "completed" and
    .head_sha == $head and .run_attempt == 1 and
    .repository.id == 1388071566 and
    .head_repository.id == 1388071566) |
  [.id, .run_attempt] | @tsv' <<<"$runs")
[[ "$run_id" =~ ^[1-9][0-9]*$ && "$artifact_id" =~ ^[1-9][0-9]*$ ]] || {
  echo 'NO_EXACT_SUCCESSFUL_COMPONENT_READY_PR_ARTIFACT' >&2; exit 1;
}

zip_name="okx-$owner-component.zip"
origin_name="published-$owner-origin.json"
zip="$RUNNER_TEMP/$zip_name"
gh api "/repos/$GITHUB_REPOSITORY/actions/artifacts/$artifact_id/zip" > "$zip"
digest="$(sha256sum "$zip" | cut -d' ' -f1)"
test "sha256:$digest" = "$artifact_digest"
python3 -B scripts/verify_component_release.py "$zip" "$digest" "$head" "$head_tree" --owner "$owner" > "$RUNNER_TEMP/component-validation.json"
jq -n --slurpfile verified "$RUNNER_TEMP/component-validation.json" \
  --arg owner "$owner" --arg merge "$ACCEPTED_MAIN" --argjson run "$run_id" \
  --argjson attempt "$run_attempt" --argjson artifact "$artifact_id" '
    $verified[0] | {
      schema: ("okx.published-" + $owner + "-origin/v1"), repository_id,
      source_head_sha, source_tree, merged_main_sha: $merge,
      run_id: $run, run_attempt: $attempt, artifact_id: $artifact,
      archive_sha256
    } + (if $owner == "research" then
      {worker_sha256: $verified[0].worker_sha256, worker_size: $verified[0].worker_size}
    else
      {engine_sha256: $verified[0].engine_sha256, engine_size: $verified[0].engine_size}
    end) + {cargo_lock_sha256: $verified[0].cargo_lock_sha256}' > "$RUNNER_TEMP/$origin_name"
(cd "$RUNNER_TEMP" && sha256sum "$zip_name" "$origin_name") > "$RUNNER_TEMP/SHA256SUMS.txt"

set -euo pipefail
test "$(gh api "/repos/$GITHUB_REPOSITORY/branches/main" --jq .commit.sha)" = "$ACCEPTED_MAIN"
tag="$owner-component-$ACCEPTED_MAIN"
# target_commitish is ignored if the tag already exists. Bind the
# actual Git ref (including peeled annotated tags) to accepted main.
tag_ref() {
  local response status body
  response="$(curl --silent --show-error \
    -H "Authorization: Bearer $GH_TOKEN" \
    -H 'Accept: application/vnd.github+json' \
    -w '\n%{http_code}' \
    "https://api.github.com/repos/$GITHUB_REPOSITORY/git/ref/tags/$tag")"
  status="${response##*$'\n'}"
  body="${response%$'\n'*}"
  case "$status" in
    200) printf '%s\n' "$body" ;;
    404) printf 'null\n' ;;
    *) echo "COMPONENT_TAG_LOOKUP_FAILED_HTTP_$status" >&2; return 1 ;;
  esac
}
verify_tag_target() {
  local required="$1" ref kind sha object
  ref="$(tag_ref)"
  if [[ "$ref" == null ]]; then
    [[ "$required" == optional ]] || { echo 'COMPONENT_PUBLISHED_TAG_REF_MISSING' >&2; return 1; }
    return 0
  fi
  kind="$(jq -r .object.type <<<"$ref")"
  sha="$(jq -r .object.sha <<<"$ref")"
  for peel in 1 2 3 4 5; do
    [[ "$sha" =~ ^[0-9a-f]{40}$ ]] || return 1
    if [[ "$kind" == commit ]]; then
      test "$sha" = "$ACCEPTED_MAIN" || { echo 'COMPONENT_TAG_REF_WRONG_COMMIT' >&2; return 1; }
      return 0
    fi
    [[ "$kind" == tag ]] || { echo 'COMPONENT_TAG_REF_INVALID_TYPE' >&2; return 1; }
    object="$(gh api "/repos/$GITHUB_REPOSITORY/git/tags/$sha")"
    kind="$(jq -r .object.type <<<"$object")"
    sha="$(jq -r .object.sha <<<"$object")"
  done
  echo 'COMPONENT_TAG_REF_ANNOTATION_DEPTH_EXCEEDED' >&2
  return 1
}
verify_tag_target optional
# Draft releases are untagged: GitHub's /releases/tags/{tag}
# endpoint only resolves published releases. Locate the one draft
# through the authenticated paginated list, then use its numeric ID
# for ALL draft reads, uploads and the publish transition.
find_release() {
  gh api --paginate "/repos/$GITHUB_REPOSITORY/releases?per_page=100" |
    jq -sc --arg tag "$tag" '
      [.[][] | select(.tag_name == $tag)] as $matches |
      if ($matches | length) > 1 then error("COMPONENT_RELEASE_TAG_COLLISION")
      elif ($matches | length) == 1 then $matches[0]
      else null end'
}
existing="$(find_release)"
if [[ "$existing" == null ]]; then
  # Never retry creation after an ambiguous 422/500. Read back the
  # unique tag; if it is absent or mismatched, stop fail-closed.
  if ! gh api --method POST "/repos/$GITHUB_REPOSITORY/releases" \
    -f tag_name="$tag" -f target_commitish="$ACCEPTED_MAIN" \
    -f name="OKX accepted standalone $owner $ACCEPTED_MAIN" \
    -f body="Exact standalone $owner PR CI bytes and provenance. No sibling binaries; no automatic Windows installation or financial actions." \
    -F draft=true -F prerelease=false > "$RUNNER_TEMP/component-release-create.json"; then
    echo 'COMPONENT_DRAFT_CREATE_AMBIGUOUS_VERIFY_ORIGIN' >&2
  fi
  # List replication can lag creation; never create a second draft.
  for poll in 1 2 3 4 5; do
    existing="$(find_release)"
    [[ "$existing" != null ]] && break
    [[ "$poll" == 5 ]] || sleep 2
  done
fi
release_id="$(jq -r .id <<<"$existing")"
[[ "$release_id" =~ ^[1-9][0-9]*$ ]] || { echo 'COMPONENT_DRAFT_ORIGIN_NOT_FOUND' >&2; exit 1; }
read_release() {
  gh api "/repos/$GITHUB_REPOSITORY/releases/$release_id"
}
verify_release_identity() {
  jq -e --argjson id "$release_id" --arg tag "$tag" --arg main "$ACCEPTED_MAIN" --arg zip "$zip_name" --arg origin "$origin_name" '
  .id == $id and .tag_name == $tag and .target_commitish == $main and .prerelease == false and
  ([.assets[].name] | length) == ([.assets[].name] | unique | length) and
  all(.assets[].name; . as $n |
    ["SHA256SUMS.txt", $zip, $origin] |
    index($n) != null)
  ' >/dev/null
}
release="$(read_release)"
verify_release_identity <<<"$release"
if jq -e '.draft == true' <<<"$release" >/dev/null; then
  for name in "$zip_name" "$origin_name" SHA256SUMS.txt; do
    expected="sha256:$(sha256sum "$RUNNER_TEMP/$name" | cut -d' ' -f1)"
    present="$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .digest // ""' <<<"$release")"
    if [[ -z "$present" ]]; then
      # Never --clobber: a duplicate 422 or uncertain upload result
      # is accepted only after the server returns the SAME bytes.
      # Upload by release ID: gh release upload TAG fails on drafts.
      if ! curl --fail-with-body --silent --show-error \
        -H "Authorization: Bearer $GH_TOKEN" \
        -H 'Accept: application/vnd.github+json' \
        -H 'Content-Type: application/octet-stream' \
        --data-binary "@$RUNNER_TEMP/$name" \
        "https://uploads.github.com/repos/$GITHUB_REPOSITORY/releases/$release_id/assets?name=$name" \
        > "$RUNNER_TEMP/component-release-upload.json"; then
        echo "COMPONENT_ASSET_UPLOAD_AMBIGUOUS_VERIFY_SHA:$name" >&2
      fi
    fi
    # Also wait for the server's uploaded state (not `starter`).
    # An existing partial asset must never be uploaded over again.
    for poll in 1 2 3 4 5; do
      release="$(read_release)"
      verify_release_identity <<<"$release"
      present="$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .digest // ""' <<<"$release")"
      state="$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .state // ""' <<<"$release")"
      size="$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .size // -1' <<<"$release")"
      asset_id="$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .id // 0' <<<"$release")"
      [[ -z "$present" || "$present" == "$expected" ]] || { echo 'COMPONENT_EXISTING_ASSET_SHA_MISMATCH' >&2; exit 1; }
      if [[ "$present" == "$expected" && "$state" == uploaded && "$size" == "$(stat -c %s "$RUNNER_TEMP/$name")" && "$asset_id" =~ ^[1-9][0-9]*$ ]]; then
        break
      fi
      [[ "$poll" == 5 ]] || sleep 2
    done
    test "$present" = "$expected"
    test "$state" = uploaded
    test "$size" = "$(stat -c %s "$RUNNER_TEMP/$name")"
    [[ "$asset_id" =~ ^[1-9][0-9]*$ ]]
  done
  # No partial draft becomes an installable release; the complete
  # origin set is read back before the single publish transition.
  release="$(read_release)"
  verify_release_identity <<<"$release"
  jq -e --arg zip "$zip_name" --arg origin "$origin_name" '([.assets[].name] | sort) ==
    ["SHA256SUMS.txt", $zip, $origin] and
    all(.assets[]; .state == "uploaded")' <<<"$release" >/dev/null
  for name in "$zip_name" "$origin_name" SHA256SUMS.txt; do
    expected="sha256:$(sha256sum "$RUNNER_TEMP/$name" | cut -d' ' -f1)"
    test "$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .digest' <<<"$release")" = "$expected"
    test "$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .state' <<<"$release")" = uploaded
    test "$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .size' <<<"$release")" = "$(stat -c %s "$RUNNER_TEMP/$name")"
    asset_id="$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .id' <<<"$release")"
    [[ "$asset_id" =~ ^[1-9][0-9]*$ ]]
  done
  verify_tag_target optional
  test "$(gh api "/repos/$GITHUB_REPOSITORY/branches/main" --jq .commit.sha)" = "$ACCEPTED_MAIN"
  if ! gh api --method PATCH "/repos/$GITHUB_REPOSITORY/releases/$release_id" \
    -F draft=false > "$RUNNER_TEMP/component-release-publish.json"; then
    echo 'COMPONENT_DRAFT_PUBLISH_AMBIGUOUS_VERIFY_RELEASE' >&2
  fi
fi
release="$(read_release)"
verify_release_identity <<<"$release"
jq -e --arg zip "$zip_name" --arg origin "$origin_name" '
  .draft == false and .prerelease == false and
  ([.assets[].name] | sort) ==
  ["SHA256SUMS.txt", $zip, $origin] and
  all(.assets[]; .state == "uploaded")
' <<<"$release" >/dev/null
for name in "$zip_name" "$origin_name" SHA256SUMS.txt; do
  expected="$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .digest' <<<"$release")"
  actual="$(sha256sum "$RUNNER_TEMP/$name" | cut -d' ' -f1)"
  test "$expected" = "sha256:$actual"
  test "$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .state' <<<"$release")" = uploaded
  test "$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .size' <<<"$release")" = "$(stat -c %s "$RUNNER_TEMP/$name")"
  asset_id="$(jq -r --arg n "$name" '.assets[] | select(.name == $n) | .id' <<<"$release")"
  [[ "$asset_id" =~ ^[1-9][0-9]*$ ]]
done
# The public tag endpoint must now resolve to this very same ID,
# never to another release with an alias/collision. The new tag can
# briefly lag the completed PATCH; retry reads only, never publish.
published=''
for poll in 1 2 3 4 5; do
  if published="$(gh api "/repos/$GITHUB_REPOSITORY/releases/tags/$tag" 2>/dev/null)"; then break; fi
  [[ "$poll" == 5 ]] || sleep 2
done
[[ -n "$published" ]] || { echo 'COMPONENT_PUBLISHED_TAG_READBACK_NOT_VISIBLE' >&2; exit 1; }
test "$(jq -r .id <<<"$published")" = "$release_id"
verify_tag_target required
test "$(gh api "/repos/$GITHUB_REPOSITORY/branches/main" --jq .commit.sha)" = "$ACCEPTED_MAIN"
echo "${owner^^}_COMPONENT_RELEASE=VERIFIED_APPEND_ONLY" >> "$GITHUB_STEP_SUMMARY"
echo "${owner^^}_RELEASE_PROVENANCE=IMMUTABLE" >> "$GITHUB_STEP_SUMMARY"
