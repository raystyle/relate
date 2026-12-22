#!/bin/sh
# The Linux glibc floor has one enforcement shape in release.yml
# (REL8-2680, the #1138 class): every job that builds a
# *-unknown-linux-gnu artifact builds it in the pinned rust:1.99-bookworm
# container — a Linux leg on the bare ubuntu-latest runner links against
# the runner's moving glibc (2.39 when #1138 was filed), which is how the
# shipped @relate/relate-linux-x64 library and the arm64 CLI binary came
# to require GLIBC_2.39 above the 2.35 the CLI spec then promised — gates the
# shipped ELF with scripts/check-glibc-floor.sh, and the arm64 APT lane
# stamps its own arch's derived floor, never the amd64 leg's value (a
# floor that binary never had).
#
# One walk, one detector, one output: scan_linux_jobs is the only walk
# of the workflow's job map (check_arm64_floor reads one lane-unique
# expression straight from the file, never the map); guard_workflow is
# the only caller of the checkers and the only speller of the guarantee
# inventory — the checkers below ARE that inventory, one checker per
# guarantee. Records decode through the one record_field accessor,
# findings go through the one finding writer, and every TAP line and
# fixture assertion reads the one captured guard run, every fixture one
# guard_case call.
#
# Output and exit contract: scripts/tests/lib/tap.sh.

set -u

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)

. "$ROOT/scripts/tests/lib/tap.sh"

WORKFLOW=$ROOT/.github/workflows/release.yml

# The pinned build container every glibc-linked Linux artifact builds in
# — the same image the CLI spec's Platform requirements names, one
# spelling here because the workflow line is what this guard reads.
# Matched literally (awk index, below), never as a regex: the tag's dots
# are image-tag dots, not metacharacters.
PINNED_CONTAINER='container: rust:1.99-bookworm'
# Matched literally too (the path's dots are filename dots).
FLOOR_GATE='scripts/check-glibc-floor.sh'
# The legs the fix landed (REL8-2680): the guard names them so a job
# rename cannot silently drop a Linux leg out from the container and the
# gate — a renamed leg fails here until the test is moved with it, the
# same drift trade every named-constant guard makes.
PINNED_LEGS='cli-linux-amd64 cli-linux-arm64 ffi-linux'
# The jobs that name a linux-gnu triple without building one — the
# packagers that repackage the FFI artifacts and the smoke that loads
# them: their triple mentions are artifact names and matrix entries,
# never a link environment. The namer checker holds this list against
# the workflow, so a job that names a triple with no recognized build
# shape must be added here (an explicit decision) or it fails the guard
# — the silent-exemption drift is what the list exists to close.
EXEMPT_NAMERS='java dotnet-nupkg npm-platform npm-smoke-gate'
# The arm64 APT lane's floor reference, the one expression the per-arch
# guarantee reads and its fixture rewrites — one spelling for both. This
# one IS a grep pattern, so its dots are escaped on purpose.
ARM64_FLOOR='needs\.cli-linux-arm64\.outputs\.glibc_floor'
# The finding tags, the guarantee names the TAP lines and fixture
# assertions grep for — one spelling each, interpolated into the
# findings and every reader. One tag, one condition: the scan tag names
# the workflow read itself, the namer tag the silent-exemption drift,
# distinct from any guarantee.
TAG_CONTAINER='container'
TAG_GATE='gate'
TAG_LEGS='legs'
TAG_ARM64='arm64'
TAG_SCAN='scan'
TAG_NAMER='namer'
# The workflow's job-header line, the one job-map grammar this file
# knows: GitHub's own job-id class — a letter or underscore first, then
# letters, digits, underscores and hyphens — at the jobs map's two-space
# indent. A grammar narrower than the platform's would let an unmatched
# job's steps append to its neighbor's body, silently inheriting that
# neighbor's container and gate marks.
JOB_HEADER='^  [A-Za-z_][A-Za-z0-9_-]*:$'

# record_field NAME RECORD — the one named-field decode: the record's
# space-separated key=value tokens split here, the asked field's value
# printed. Every consumer reads a record through this accessor, never by
# column position or substring.
record_field() { # $1 = field name, $2 = record
	printf '%s\n' "$2" | tr ' ' '\n' | sed -n "s/^$1=//p"
}

# finding TAG MESSAGE... — the one "[tag] message" writer: every
# checker's finding goes through here, so the format has one spelling
# and the readers (assert_absent, guard_case) match it as a literal.
finding() { # $1 = tag, rest = message
	tag=$1
	shift
	printf '[%s] %s\n' "$tag" "$*"
}

# scan_linux_jobs FILE — the one walk over the workflow's job map, one
# named-field record per job that NAMES a linux-gnu target:
# "id=<id> builds=<0|1> container=<0|1> gate=<0|1>". builds is 1 when
# the body also runs a cargo build with --target (the recognized build
# shape) — a comment naming a triple without a build is not a link
# environment — and the namer checker holds the builds=0 records against
# the exempt inventory.
scan_linux_jobs() { # $1 = workflow file
	awk -v pin="$PINNED_CONTAINER" -v gate="$FLOOR_GATE" -v header="$JOB_HEADER" '
		function flush() {
			if (id == "" || body !~ /unknown-linux-gnu/) {
				return
			}
			builds = (body ~ /cargo( auditable)? build/ && body ~ /--target/)
			printf "id=%s builds=%d container=%d gate=%d\n", \
				id, builds, (index(body, pin) > 0), (index(body, gate) > 0)
		}
		$0 ~ header { flush(); id = $1; sub(/:$/, "", id); body = ""; next }
		{ body = body $0 "\n" }
		END { flush() }
	' "$1"
}

# The checkers: one guarantee each, findings on stdout, silent when met,
# every one reading its records through record_field. apt-repo's needs
# list carries no checker of its own: GitHub's own workflow validation
# refuses an outputs reference to a job outside the needs list, so the
# arm64-floor checker's expression reference cannot outlive the needs
# entry — which is also why that checker greps the whole file rather
# than an extracted apt-repo block: the outputs expression is
# lane-unique, and the platform's validation keeps it coupled to the
# lane that needs the job.
check_container() { # $1 = scan records
	printf '%s\n' "$1" | while IFS= read -r record; do
		if [ "$(record_field builds "$record")" = 1 ] \
			&& [ "$(record_field container "$record")" = 0 ]; then
			finding "$TAG_CONTAINER" "$(record_field id "$record") builds a linux-gnu target outside the pinned $PINNED_CONTAINER job"
		fi
	done
}

check_gate() { # $1 = scan records
	printf '%s\n' "$1" | while IFS= read -r record; do
		if [ "$(record_field builds "$record")" = 1 ] \
			&& [ "$(record_field gate "$record")" = 0 ]; then
			finding "$TAG_GATE" "$(record_field id "$record") ships a linux-gnu artifact with no $FLOOR_GATE gate"
		fi
	done
}

check_legs_present() { # $1 = scan records — each pinned leg's id must equal some
	# record's id field: field equality through the accessor, never a
	# substring or a trailing-space trick.
	for leg in $PINNED_LEGS; do
		if ! printf '%s\n' "$1" | while IFS= read -r record; do
			record_field id "$record" | grep -qxF "$leg" && exit 0
		done; then
			finding "$TAG_LEGS" "$leg is gone: a pinned-container Linux leg stopped building"
		fi
	done
}

check_arm64_floor() { # $1 = workflow file
	grep -q "$ARM64_FLOOR" "$1" \
		|| finding "$TAG_ARM64" "apt-repo: the arm64 lane does not read cli-linux-arm64's derived floor"
}

check_namers() { # $1 = scan records — a record that names a linux-gnu target with
	# no recognized build shape must carry an explicitly exempted id;
	# anything else is the silent-exemption drift: the build grammar or
	# the exempt inventory needs the job, not a shrug. Membership is
	# whole-token (the space-delimited case pattern), never a substring —
	# a suffix id of an exempt id is a different job.
	printf '%s\n' "$1" | while IFS= read -r record; do
		id=$(record_field id "$record")
		case " $EXEMPT_NAMERS " in
		*" $id "*)
			continue
			;;
		esac
		if [ "$(record_field builds "$record")" = 0 ]; then
			finding "$TAG_NAMER" "$id names a linux-gnu target with no recognized cargo build — extend the exempt list or the build grammar"
		fi
	done
}

# guard_workflow FILE — the guard as one command, the only caller of the
# checkers and the only speller of the guarantee inventory: every checker
# over one scan, tagged findings printed (each naming its job or lane),
# non-zero when any guarantee is unmet; silent and zero when the workflow
# holds all of them. A broken read is terminal — an empty scan (an awk
# or file failure producing no jobs) reports exactly its own cause and
# returns before the guarantee checkers see the empty record, so a
# failed read is never a wall of secondary findings.
guard_workflow() { # $1 = workflow file
	scan=$(scan_linux_jobs "$1")
	if [ -z "$scan" ]; then
		finding "$TAG_SCAN" "the scan produced no jobs — the workflow read failed"
		return 1
	fi
	findings=$(check_container "$scan"
		check_gate "$scan"
		check_legs_present "$scan"
		check_arm64_floor "$1"
		check_namers "$scan")
	if [ -n "$findings" ]; then
		printf '%s\n' "$findings"
		return 1
	fi
}

# guard_case DESC WORKFLOW EXPECTED-TAG EXPECTED-SUBJECT — the one
# fixture shape: run the guard once captured over the case's workflow,
# assert the refusal, and assert the expected tagged finding names the
# case's subject (the job or lane the finding is about). The caller
# builds the workflow file (a synthetic leg appended, or the committed
# one rewritten); the case states its input, its tag and its subject,
# and the "[tag] subject" needle is built here, once.
guard_case() { # $1 = description, $2 = workflow file, $3 = expected tag, $4 = expected subject
	name=$(basename "$2" .yml)
	tap_run_capture "$sandbox/$name.out" "$sandbox/$name.err" -- \
		guard_workflow "$2"
	tap_check_refusal "$1 fails the guard" "$tap_status"
	grep -qF "[$3] $4" "$sandbox/$name.out"; tap_check "$1: the finding names it" $?
}

tap_sandbox release-linux-floor

# The committed workflow: one guard run, one capture — the aggregate
# verdict and every named guarantee read the same output, the tags in
# the findings naming their guarantee.
tap_run_capture "$sandbox/guard.out" "$sandbox/guard.err" -- \
	guard_workflow "$WORKFLOW"
[ "$tap_status" -eq 0 ]; tap_check "the aggregate guard exits zero on release.yml" $?
[ ! -s "$sandbox/guard.out" ]; tap_check "the aggregate guard is silent on release.yml" $?
assert_absent "every linux-gnu build runs in the pinned container ($PINNED_LEGS)" \
	"[$TAG_CONTAINER]" "$sandbox/guard.out"
assert_absent "every linux-gnu build gates its shipped ELF with $FLOOR_GATE" \
	"[$TAG_GATE]" "$sandbox/guard.out"
assert_absent "the pinned legs are all present" \
	"[$TAG_LEGS]" "$sandbox/guard.out"
assert_absent "apt-repo's arm64 lane reads cli-linux-arm64's derived floor" \
	"[$TAG_ARM64]" "$sandbox/guard.out"
assert_absent "the workflow read produces jobs" \
	"[$TAG_SCAN]" "$sandbox/guard.out"
assert_absent "no unrecognized linux-gnu namer" \
	"[$TAG_NAMER]" "$sandbox/guard.out"

# A linux-gnu cargo build on the bare runner — the exact #1138 drift.
# The job id is underscore-shaped on purpose: GitHub's id class allows
# it, so the scanner's grammar must too — an id the header pattern
# missed would silently inherit its neighbor's container and gate marks.
cat >"$sandbox/bare-leg.yml" <<'FIXTURE'
  bogus_bare_leg:
    runs-on: ubuntu-latest
    steps:
      - run: cargo build -p relate-ffi --release --target x86_64-unknown-linux-gnu
FIXTURE
cat "$WORKFLOW" "$sandbox/bare-leg.yml" >"$sandbox/bare-leg-workflow.yml"
guard_case "a bare-runner linux-gnu build (underscore id)" \
	"$sandbox/bare-leg-workflow.yml" "$TAG_CONTAINER" bogus_bare_leg

# The pinned container without the floor gate — the gate is not implied
# by the container, a shipped .so must be checked.
cat >"$sandbox/gateless-leg.yml" <<'FIXTURE'
  bogus-gateless-leg:
    runs-on: ubuntu-latest
    container: rust:1.99-bookworm
    steps:
      - run: cargo build -p relate-ffi --release --target aarch64-unknown-linux-gnu
FIXTURE
cat "$WORKFLOW" "$sandbox/gateless-leg.yml" >"$sandbox/gateless-workflow.yml"
guard_case "a gated-container build without the floor gate" \
	"$sandbox/gateless-workflow.yml" "$TAG_GATE" bogus-gateless-leg

# apt-repo's floor expression reverted to the single amd64 value — the
# arm64 .deb stamped with a floor its binary never had, the exact
# metadata lie the fix removed. The finding's subject is the lane.
sed "s/$ARM64_FLOOR/needs.cli-linux-amd64.outputs.glibc_floor/g" \
	"$WORKFLOW" >"$sandbox/amd64-floor-workflow.yml"
guard_case "apt-repo stamping the amd64 floor into the arm64 lane" \
	"$sandbox/amd64-floor-workflow.yml" "$TAG_ARM64" apt-repo

# A pinned leg renamed in the workflow — the container and gate marks
# still hold on the renamed job, but the named-legs guarantee must fire:
# the guard is what pins the job ids the APT floor expression and the
# tag job's needs list lean on. The rewrite touches only the job key, so
# the arm64-floor expression stays present and the case isolates the
# legs checker; the subject is the leg that vanished.
sed 's/^  cli-linux-arm64:/  cli-linux-arm64-gone:/' \
	"$WORKFLOW" >"$sandbox/renamed-leg-workflow.yml"
guard_case "a pinned leg renamed away" \
	"$sandbox/renamed-leg-workflow.yml" "$TAG_LEGS" cli-linux-arm64

# A job that names a linux-gnu target without the recognized build
# shape — the indirected-build drift the exempt inventory exists to
# catch: not a packager, not a builder, so the guard must demand an
# explicit decision (exempt it or teach the grammar). The id is a
# suffix-shaped near-miss on purpose: whole-token membership, not
# substring, is what must keep it out of the exempt set.
cat >"$sandbox/indirect-leg.yml" <<'FIXTURE'
  nupkg:
    runs-on: ubuntu-latest
    steps:
      - run: bash scripts/build-it.sh --target x86_64-unknown-linux-gnu
FIXTURE
cat "$WORKFLOW" "$sandbox/indirect-leg.yml" >"$sandbox/indirect-leg-workflow.yml"
guard_case "an indirect linux-gnu build (suffix-id near-miss)" \
	"$sandbox/indirect-leg-workflow.yml" "$TAG_NAMER" nupkg

# An unreadable workflow (here: empty) must fail closed — an empty scan
# is a broken read, never a pass. The finding's subject is the scan.
guard_case "an empty workflow" /dev/null "$TAG_SCAN" "the scan"

tap_done
