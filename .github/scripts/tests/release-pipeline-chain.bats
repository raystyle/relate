# Chain-lock tests for the decoupled release pipeline and Slack announcement.
#
# Local run:
#   bats .github/scripts/tests/release-pipeline-chain.bats
#
# Requirements:
#   bats-core >= 1.5.0  (brew install bats-core)
#   sed, grep (POSIX)

bats_require_minimum_version 1.5.0

TESTS_DIR="$(cd "$(dirname "$BATS_TEST_FILENAME")" && pwd)"
WORKFLOWS_DIR="$(cd "${TESTS_DIR}/../.." && pwd)/workflows"
RELEASE_YML="${WORKFLOWS_DIR}/release.yml"
RELEASE_NOTES_YML="${WORKFLOWS_DIR}/release-notes.yml"
PUBLISH_RELEASES_JSON_YML="${WORKFLOWS_DIR}/publish-releases-json.yml"
SLACK_ANNOUNCE_YML="${WORKFLOWS_DIR}/slack-announce.yml"

setup() {
  [ -f "${RELEASE_YML}" ]
  [ -f "${RELEASE_NOTES_YML}" ]
  [ -f "${PUBLISH_RELEASES_JSON_YML}" ]
  [ -f "${SLACK_ANNOUNCE_YML}" ]
}

chained_slack_line() {
  sed -n '/^  release-notes:$/,/^  [^ #]/p' "${RELEASE_YML}" \
    | grep '^      slack:' || true
}

post_to_slack_if_line() {
  sed -n '/^      - name: Post to Slack$/,/^      [^ ]/p' "${RELEASE_NOTES_YML}" \
    | grep '^        if:' || true
}

release_notes_group_line() {
  sed -n '/^concurrency:$/,/^[^ #]/p' "${RELEASE_NOTES_YML}" \
    | grep '^  group:' || true
}

slack_announce_concurrency_block() {
  sed -n '/^concurrency:$/,/^[^ #]/p' "${SLACK_ANNOUNCE_YML}" || true
}

slack_announce_permissions_block() {
  sed -n '/^permissions:$/,/^[^ #]/p' "${SLACK_ANNOUNCE_YML}" || true
}

payload_upload_name_line() {
  sed -n '/^      - name: Upload Slack payload for the announce workflow$/,/^      [^ ]/p' "${RELEASE_NOTES_YML}" \
    | grep '^          name:' || true
}

validate_payload_lines() {
  sed -n '/^      - name: Validate artifacts$/,/^      [^ ]/p' "${RELEASE_NOTES_YML}" \
    | grep 'slack-payload.json' || true
}

validate_step_lines() {
  sed -n '/^      - name: Validate artifacts$/,/^      [^ ]/p' "${RELEASE_NOTES_YML}" || true
}

poke_step_lines() {
  sed -n '/^      - name: Poke relate-web (repository_dispatch)$/,/^      [^ ]/p' "$1" || true
}

step_block() {
  sed -n "/^      - name: $2\$/,/^      - name:/p" "$1" || true
}

@test "release.yml no longer carries slack-announce or self-update-smoke jobs" {
  ! grep -q '^  slack-announce:$' "${RELEASE_YML}"
  ! grep -q '^  self-update-smoke:$' "${RELEASE_YML}"
}

@test "release.yml poke sends announce:true while publish-releases-json.yml backfill never does" {
  release_poke="$(poke_step_lines "${RELEASE_YML}")"
  backfill_poke="$(poke_step_lines "${PUBLISH_RELEASES_JSON_YML}")"
  [ -n "${release_poke}" ]
  [ -n "${backfill_poke}" ]
  grep -qF '\"announce\":true' <<< "${release_poke}"
  ! grep -qF '\"announce\":true' <<< "${backfill_poke}"
  grep -qF '\"announce\":false' <<< "${backfill_poke}"
}

@test "the chained release-notes call defers the Slack post (slack: false)" {
  slack_line="$(chained_slack_line)"
  [ -n "${slack_line}" ]
  grep -qF "slack: false" <<< "${slack_line}"
}

@test "release-notes.yml's Post-to-Slack step keeps its publish && slack gate" {
  if_line="$(post_to_slack_if_line)"
  [ -n "${if_line}" ]
  grep -qF "env.PUBLISH == 'true' && env.SLACK == 'true'" <<< "${if_line}"
}

@test "release-notes.yml uploads a versioned Slack payload artifact and slack-announce.yml locates it by version" {
  upload_line="$(payload_upload_name_line)"
  download_step="$(step_block "${SLACK_ANNOUNCE_YML}" "Download the generated Slack payload")"
  [ -n "${upload_line}" ]
  [ -n "${download_step}" ]
  grep -qF 'name: release-notes-slack-payload-v${{ env.RELEASE_VERSION }}' <<< "${upload_line}"
  grep -qF 'artifact_name="release-notes-slack-payload-${RELEASE_TAG}"' <<< "${download_step}"
  grep -qF '/repos/${GITHUB_REPOSITORY}/actions/artifacts?name=${artifact_name}' <<< "${download_step}"
  grep -qF '.expired == false' <<< "${download_step}"
  grep -qF '.workflow_run.head_branch == "main"' <<< "${download_step}"
  grep -qF '.workflow_run.head_repository_id == .workflow_run.repository_id' <<< "${download_step}"
  grep -qF 'sort_by(.created_at) | reverse' <<< "${download_step}"
  grep -qF 'unzip -oq "${zip_path}" slack-payload.json -d target/release-notes' <<< "${download_step}"
}

@test "slack-announce.yml joins the release-notes-v<version> concurrency group with cancel-in-progress: false" {
  rn_group="$(release_notes_group_line)"
  sa_conc="$(slack_announce_concurrency_block)"
  [ -n "${rn_group}" ]
  [ -n "${sa_conc}" ]
  grep -qF "group: release-notes-\${{ format('v{0}', inputs.version) }}" <<< "${rn_group}"
  grep -qF 'group: release-notes-v${{ inputs.version }}' <<< "${sa_conc}"
  grep -qF 'cancel-in-progress: false' <<< "${sa_conc}"
}

@test "slack-announce.yml declares least-privilege permissions (contents: read, actions: read)" {
  perms="$(slack_announce_permissions_block)"
  [ -n "${perms}" ]
  grep -qF 'contents: read' <<< "${perms}"
  grep -qF 'actions: read' <<< "${perms}"
  ! grep -qF ': write' <<< "${perms}"
}

@test "slack-announce.yml validates bare semver version input before any GITHUB_ENV write" {
  sed -n '/^on:$/,/^permissions:$/p' "${SLACK_ANNOUNCE_YML}" >"${BATS_TMPDIR}/on.yml"
  grep -qF 'workflow_dispatch:' "${BATS_TMPDIR}/on.yml"
  sed -n '/^      version:$/,/^      [^ ]/p' "${BATS_TMPDIR}/on.yml" | grep -qF 'required: true'
  sed -n '/^      version:$/,/^      [^ ]/p' "${BATS_TMPDIR}/on.yml" | grep -qF 'type: string'
  sed -n '/^      force:$/,/^      [^ ]/p' "${BATS_TMPDIR}/on.yml" | grep -qF 'type: boolean'
  sed -n '/^      force:$/,/^      [^ ]/p' "${BATS_TMPDIR}/on.yml" | grep -qF 'default: false'

  resolve_step="$(step_block "${SLACK_ANNOUNCE_YML}" "Resolve run context")"
  [ -n "${resolve_step}" ]
  regex_at="$(grep -nF '^[0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?$' <<< "${resolve_step}" | head -n 1 | cut -d: -f1)"
  env_at="$(grep -nF '>> "$GITHUB_ENV"' <<< "${resolve_step}" | head -n 1 | cut -d: -f1)"
  [ -n "${regex_at}" ]
  [ -n "${env_at}" ]
  [ "${regex_at}" -lt "${env_at}" ]
}

@test "slack-announce.yml patches ca-certificates, sparse-checkouts tag scripts, and guards duplicates" {
  grep -qF 'Patch CVE-2026-111943 (eMudhra CA compromise)' "${SLACK_ANNOUNCE_YML}"
  checkout_step="$(step_block "${SLACK_ANNOUNCE_YML}" "Checkout release scripts (sparse)")"
  grep -qF 'ref: ${{ env.RELEASE_TAG }}' <<< "${checkout_step}"
  grep -qF 'persist-credentials: false' <<< "${checkout_step}"
  grep -qF '.github/scripts' <<< "${checkout_step}"
  grep -qF 'scripts/lib' <<< "${checkout_step}"
  dedup_step="$(step_block "${SLACK_ANNOUNCE_YML}" "Check for prior announcement")"
  grep -qF 'actions/workflows/slack-announce.yml/runs?status=success' <<< "${dedup_step}"
  grep -qF 'if [ "${FORCE}" = "true" ]; then' <<< "${dedup_step}"
}

@test "slack-announce.yml polls releases.json, runs self-update-smoke, then invokes release-notes-slack.sh" {
  poll_at="$(grep -n '^      - name: Wait for live releases.json$' "${SLACK_ANNOUNCE_YML}" | cut -d: -f1)"
  smoke_at="$(grep -n '^      - name: Run the self-update smoke$' "${SLACK_ANNOUNCE_YML}" | cut -d: -f1)"
  download_at="$(grep -n '^      - name: Download the generated Slack payload$' "${SLACK_ANNOUNCE_YML}" | cut -d: -f1)"
  post_at="$(grep -n '^      - name: Post the announcement to Slack$' "${SLACK_ANNOUNCE_YML}" | cut -d: -f1)"
  [ -n "${poll_at}" ]
  [ -n "${smoke_at}" ]
  [ -n "${download_at}" ]
  [ -n "${post_at}" ]
  [ "${poll_at}" -lt "${smoke_at}" ]
  [ "${smoke_at}" -lt "${download_at}" ]
  [ "${download_at}" -lt "${post_at}" ]

  poll_step="$(step_block "${SLACK_ANNOUNCE_YML}" "Wait for live releases.json")"
  grep -qF 'https://relatedb.ai/releases.json' <<< "${poll_step}"
  grep -qF '.latest.tag // empty' <<< "${poll_step}"
  grep -qF 'did not serve .latest.tag == ${RELEASE_TAG} within 60s' <<< "${poll_step}"

  smoke_step="$(step_block "${SLACK_ANNOUNCE_YML}" "Run the self-update smoke")"
  grep -qF 'bash .github/scripts/self-update-smoke.sh' <<< "${smoke_step}"

  post_step="$(sed -n '/^      - name: Post the announcement to Slack$/,$p' "${SLACK_ANNOUNCE_YML}")"
  grep -qF "PUBLISH: 'true'" <<< "${post_step}"
  grep -qF 'SLACK_WEBHOOK_URL: ${{ secrets.SLACK_WEBHOOK_URL }}' <<< "${post_step}"
  grep -qF 'FIREWORKS_API_KEY: ${{ secrets.FIREWORKS_API_KEY }}' <<< "${post_step}"
  grep -qF '.github/scripts/release-notes-slack.sh target/release-notes/slack-payload.json' <<< "${post_step}"
}

@test "Validate artifacts scans the Slack payload for the FIREWORKS_API_KEY value" {
  payload_lines="$(validate_payload_lines)"
  step_lines="$(validate_step_lines)"
  [ -n "${payload_lines}" ]
  grep -qF 'for probe in "${FIREWORKS_API_KEY}" "${KEY_B64}"; do' <<< "${step_lines}"
  grep -qF 'grep -qF "${probe}" target/release-notes/slack-payload.json' <<< "${payload_lines}"
  grep -qF 'grep -qiF "${KEY_HEX}" target/release-notes/slack-payload.json' <<< "${payload_lines}"
}

@test "the payload secret scan is gated only on the key existing (every upload path)" {
  step_lines="$(validate_step_lines)"
  [ -n "${step_lines}" ]
  grep -qF 'if [ -n "${FIREWORKS_API_KEY}" ]; then' <<< "${step_lines}"
}

@test "a secret-bearing payload fails closed with an ::error:: naming the payload file" {
  payload_lines="$(validate_payload_lines)"
  [ -n "${payload_lines}" ]
  grep -qF '::error::target/release-notes/slack-payload.json contains the FIREWORKS_API_KEY value (raw or encoded) - refusing to upload' <<< "${payload_lines}"
}

@test "the payload secret scan sits before the upload step" {
  scan_at="$(grep -nF 'for probe in "${FIREWORKS_API_KEY}" "${KEY_B64}"; do' "${RELEASE_NOTES_YML}" | head -n 1 | cut -d: -f1)"
  upload_at="$(grep -n '^      - name: Upload Slack payload for the announce workflow$' "${RELEASE_NOTES_YML}" | cut -d: -f1)"
  [ -n "${scan_at}" ]
  [ -n "${upload_at}" ]
  [ "${scan_at}" -lt "${upload_at}" ]
}

@test "release.yml offers the offline dispatch input" {
  grep -qF 'offline:' "${RELEASE_YML}"
  sed -n '/^      offline:$/,/^permissions:$/p' "${RELEASE_YML}" \
    | grep -qF 'type: boolean'
}

@test "release.yml dispatch inputs are bump, registries (default true), offline (default false), with no winget_dry_run" {
  sed -n '/^on:$/,/^permissions:$/p' "${RELEASE_YML}" >"${BATS_TMPDIR}/release-on.yml"
  inputs="$(grep -E '^      [a-z_]+:$' "${BATS_TMPDIR}/release-on.yml" | sed 's/^      //; s/:$//' | tr '\n' ' ')"
  [ "${inputs}" = "bump registries offline " ]
  sed -n '/^      registries:$/,/^      [^ ]/p' "${BATS_TMPDIR}/release-on.yml" | grep -qF 'default: true'
  sed -n '/^      registries:$/,/^      [^ ]/p' "${BATS_TMPDIR}/release-on.yml" | grep -qF 'type: boolean'
  sed -n '/^      offline:$/,/^permissions:$/p' "${BATS_TMPDIR}/release-on.yml" | grep -qF 'default: false'
  sed -n '/^      offline:$/,/^permissions:$/p' "${BATS_TMPDIR}/release-on.yml" | grep -qF 'type: boolean'
  ! grep -qF 'winget_dry_run' "${RELEASE_YML}"
}

@test "the relate-web poke is gated off on offline releases (the assets still attach)" {
  poke_lines="$(poke_step_lines "${RELEASE_YML}")"
  [ -n "${poke_lines}" ]
  grep -qF 'if: ${{ !inputs.offline }}' <<< "${poke_lines}"
  attach_step="$(step_block "${RELEASE_YML}" "Attach releases.json and the installers to the release")"
  [ -n "${attach_step}" ]
  ! grep -q '^        if:' <<< "${attach_step}"
}

@test "npm-main injects the platform registry pins and verifies the packed manifest (the repo manifest stays file:-linked)" {
  sed -n '/^  npm-main:/,/^  tag:/p' "${RELEASE_YML}" >"${BATS_TMPDIR}/npm-main.yml"
  pin_step="$(grep -n 'Pin the platform optionalDependencies' "${BATS_TMPDIR}/npm-main.yml" | head -1 | cut -d: -f1)"
  pack_step="$(grep -n '^      - name: npm pack$' "${BATS_TMPDIR}/npm-main.yml" | head -1 | cut -d: -f1)"
  [ -n "${pin_step}" ]
  [ -n "${pack_step}" ]
  [ "${pin_step}" -lt "${pack_step}" ]
  grep -qF 'python3 scripts/lib/npm_json.py pin clients/javascript/package.json' "${BATS_TMPDIR}/npm-main.yml"
  grep -qF 'assert all(not str(v).startswith("file:") for v in pins.values()), pins' "${BATS_TMPDIR}/npm-main.yml"
}
