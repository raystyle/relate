# shellcheck shell=sh
# The CPU-comparability policy's one home: a host with fewer CPUs than the
# lane requires cannot give comparable numbers, and a probe that fails or
# answers with something other than a positive integer refuses by name
# instead of skipping the check. Sourced by baseline-env.sh and
# baseline-container.sh, which call it before any docker work.
#
#   check_host_cpus <label> <required-cpus>   -> 0 when the host can give
#                                                comparable numbers
check_host_cpus() {
	_label="${1:?check_host_cpus needs a label}"
	_required="${2:?check_host_cpus needs the required CPU count}"
	case "${_required}" in
		'' | *[!0-9]* | 0)
			echo "${_label}: BASELINE_CPUS '${_required}' is not a positive integer" >&2
			return 1
			;;
	esac
	if ! _cpus="$(getconf _NPROCESSORS_ONLN 2>/dev/null)"; then
		echo "${_label}: cannot read the host CPU count (getconf _NPROCESSORS_ONLN failed); refusing, results would not be comparable" >&2
		return 1
	fi
	case "${_cpus}" in
		'' | *[!0-9]* | 0)
			echo "${_label}: host CPU count '${_cpus}' is not a positive integer; refusing, results would not be comparable" >&2
			return 1
			;;
	esac
	if [ "${_cpus}" -lt "${_required}" ]; then
		echo "${_label}: host has ${_cpus} CPUs, fewer than BASELINE_CPUS=${_required}; results are not comparable" >&2
		return 1
	fi
}
